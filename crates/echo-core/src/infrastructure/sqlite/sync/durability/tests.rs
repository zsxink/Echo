//! Export context provenance without borrowing the globally selected binding.
use super::*;
use crate::application::ports::{LibraryRepository, LocalSyncQueuePort};
use crate::domain::library::durability::ChangeOrigin;
use crate::domain::{
    entities::LibraryRoot,
    library::durability::StateTarget,
    sync::{AuthorityId, Epoch, LibraryId, SyncBinding},
};
use crate::infrastructure::sqlite::SqliteDatabase;
use serde_json::json;
use std::sync::Arc;

struct Fixture {
    directory: tempfile::TempDir,
    db: SqliteDatabase,
    a: LibraryRootId,
    b: LibraryRootId,
    object: Uuid,
    a_binding: SyncBinding,
    b_binding: SyncBinding,
}
/// The parsed payload of a state, for assertions.
fn payload_of(state: &DurableStateChange) -> serde_json::Value {
    state.payload.try_value().expect("payload")
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let db = SqliteDatabase::open(dir.path().join("scope.sqlite")).unwrap();
    let a = LibraryRootId::new();
    let b = LibraryRootId::new();
    for root in [a, b] {
        LibraryRepository::upsert(
            &db,
            &LibraryRoot::new(root, dir.path().join(root.to_string()), false, true),
        )
        .unwrap();
    }
    let a_binding = SyncBinding {
        library_id: LibraryId::new(),
        authority_id: AuthorityId::new(),
        epoch: Epoch::INITIAL,
    };
    let mut b_binding = a_binding;
    b_binding.authority_id = AuthorityId::new();
    let object = Uuid::new_v4();
    db.bind_sync_library(a_binding, true, a).unwrap();
    insert_confirmed(&db, object, "A");
    db.bind_sync_library(b_binding, true, b).unwrap();
    insert_confirmed(&db, object, "B");
    Fixture {
        directory: dir,
        db,
        a,
        b,
        object,
        a_binding,
        b_binding,
    }
}
#[test]
fn library_durability_sync_export_keeps_target_active_and_archived_binding() {
    let fixture = fixture();
    let db = &fixture.db;
    let (a, b, a_binding, b_binding) = (fixture.a, fixture.b, fixture.a_binding, fixture.b_binding);
    let a_states = db.with_reader(|c| export_sync_state(c, a)).unwrap();
    let b_states = db.with_reader(|c| export_sync_state(c, b)).unwrap();
    let a_state = a_states
        .iter()
        .find(|s| s.kind == StateKind::Confirmed)
        .unwrap();
    let b_state = b_states
        .iter()
        .find(|s| s.kind == StateKind::Confirmed)
        .unwrap();
    assert_eq!(
        a_state.key.as_ref().unwrap().namespace,
        StateNamespace::Bound { binding: a_binding }
    );
    assert_eq!(
        b_state.key.as_ref().unwrap().namespace,
        StateNamespace::Bound { binding: b_binding }
    );
    assert_ne!(a_state.id, b_state.id);
    assert_eq!(payload_of(a_state)["payload"]["title"], "A");
    assert_eq!(payload_of(b_state)["payload"]["title"], "B");
    db.writer
        .run(move |c| {
            c.execute("UPDATE sync_binding SET epoch=2", [])
                .map_err(storage)?;
            Ok(())
        })
        .unwrap();
    let changed = db.with_reader(|c| export_sync_state(c, b)).unwrap();
    assert_ne!(
        b_state.id,
        changed
            .iter()
            .find(|s| s.kind == StateKind::Confirmed)
            .unwrap()
            .id
    );
}
#[test]
fn library_durability_sync_export_versions_legacy_reanchor_without_changing_event_id() {
    let fixture = fixture();
    let db = &fixture.db;
    let (b, object) = (fixture.b, fixture.object);
    let author: Uuid = db
        .with_reader(|c| {
            let raw: String = c
                .query_row(
                    "SELECT value FROM device_state WHERE key='device_id'",
                    [],
                    |r| r.get(0),
                )
                .map_err(storage)?;
            raw.parse().map_err(storage)
        })
        .unwrap();
    let mutation = Uuid::new_v4();
    db.writer.run(move |c| {
        c.execute("INSERT INTO sync_mutations(mutation_id,origin_device_id,origin_seq,previous_mutation_id,object_type,object_uuid,operation,local_revision,base_object_version,payload_json,payload_digest,status,created_at,resource_refs_json,local_root_uuid) VALUES(?1,?2,3,?3,'song',?4,'upsert',9,2,?5,?6,'pending',1234,'[]',?7)",params![mutation.to_string(),author.to_string(),Uuid::new_v4().to_string(),object.to_string(),"{ \"title\" : \"original\" }","a".repeat(64),b.to_string()]).map_err(storage)?;
        Ok(())
    }).unwrap();
    let before = db.with_reader(|c| export_sync_state(c, b)).unwrap();
    let frozen = before
        .iter()
        .find(|s| s.kind == StateKind::Pending)
        .unwrap();
    assert_eq!(
        frozen.key.as_ref().unwrap().namespace,
        StateNamespace::LegacyEvidence { source_root: b }
    );
    assert!(matches!(
        frozen.key.as_ref().unwrap().target,
        StateTarget::Mutation { .. }
    ));
    assert_ne!(frozen.id, mutation);
    assert_eq!(
        payload_of(frozen)["frozen"]["original_body"],
        "{ \"title\" : \"original\" }"
    );
    assert_eq!(
        payload_of(frozen)["frozen"]["candidate"]["mutation_id"],
        json!(mutation)
    );
    // The real queue rebase remains legal. It creates a new immutable evidence
    // version while preserving the original event identity and old body.
    let predecessor = crate::domain::sync::MutationId::new();
    assert_eq!(
        db.rebase_local_chain(crate::domain::sync::OriginAnchor {
            origin_seq: 70,
            last_mutation_id: Some(predecessor)
        })
        .unwrap(),
        1
    );
    let rebased = db.with_reader(|c| export_sync_state(c, b)).unwrap();
    let rebased_frozen = rebased
        .iter()
        .find(|s| s.kind == StateKind::Pending)
        .unwrap();
    assert_ne!(frozen.id, rebased_frozen.id);
    assert_eq!(
        payload_of(rebased_frozen)["frozen"]["candidate"]["mutation_id"],
        json!(mutation)
    );
    assert_eq!(
        payload_of(rebased_frozen)["frozen"]["candidate"]["origin_seq"],
        71
    );
    assert_eq!(
        payload_of(rebased_frozen)["frozen"]["candidate"]["previous_mutation_id"],
        json!(predecessor)
    );
    let history = crate::domain::library::durability::LibraryReplay {
        checkpoint: Some(crate::domain::library::durability::LibraryCheckpoint {
            library_id: crate::domain::library::LibraryId::from_uuid(Uuid::new_v4()),
            library_commit_seq: 1,
            head_digest: "a".repeat(64),
            records: vec![],
            state: before.clone(),
            resources: vec![],
        }),
        commits: vec![],
    };
    history.validate_state_extension(&rebased).unwrap();
    db.writer.run(move |c| {
        c.execute("UPDATE sync_mutations SET status='confirmed',outcome_json='{\"sequence\":99}' WHERE mutation_id=?1",[mutation.to_string()]).map_err(storage)?;
        Ok(())
    }).unwrap();
    let after = db.with_reader(|c| export_sync_state(c, b)).unwrap();
    assert_eq!(
        rebased_frozen,
        after.iter().find(|s| s.kind == StateKind::Pending).unwrap()
    );
    let before_disposition = rebased
        .iter()
        .find(|s| s.kind == StateKind::PendingDisposition)
        .unwrap();
    let after_disposition = after
        .iter()
        .find(|s| s.kind == StateKind::PendingDisposition)
        .unwrap();
    assert_eq!(before_disposition.id, after_disposition.id);
    assert_ne!(before_disposition.payload, after_disposition.payload);
}
fn insert_confirmed(db: &SqliteDatabase, object: Uuid, title: &str) {
    let body = json!({"title":title}).to_string();
    db.writer.run(move |c| {
        c.execute("INSERT INTO sync_object_versions(object_type,object_uuid,object_version,commit_seq,payload_json,is_tombstone,changed_at_ms) VALUES('song',?1,1,1,?2,0,10)",params![object.to_string(),body]).map_err(storage)?;
        Ok(())
    }).unwrap();
}

#[test]
fn library_durability_sync_export_preserves_incomplete_replica_receipts() {
    let fixture = fixture();
    let author = Uuid::new_v4();
    let mutation = Uuid::new_v4();
    let raw = "{ \"applied\" : true }";
    fixture.db.writer.run(move |c| {
        c.execute("INSERT INTO sync_inbox(origin_device_id,mutation_id,payload_digest,outcome_json,commit_seq,received_at) VALUES(?1,?2,?3,?4,1,42)",params![author.to_string(),mutation.to_string(),"a".repeat(64),raw]).map_err(storage)?;
        Ok(())
    }).unwrap();
    let states = fixture
        .db
        .with_reader(|c| export_sync_state(c, fixture.b))
        .unwrap();
    let receipt = states
        .iter()
        .find(|state| state.kind == StateKind::Receipt)
        .unwrap();
    assert_eq!(payload_of(receipt)["schema"], "echo.sync.receipt.v1");
    assert_eq!(payload_of(receipt)["original_outcome"], raw);
    assert_eq!(payload_of(receipt)["outcome"], json!({"applied":true}));
    assert_eq!(payload_of(receipt)["received_at"], 42);
    assert_eq!(payload_of(receipt)["sequence"], 1);
    receipt.validate().unwrap();
}

mod batch_confirmation;
mod confirmations;
mod publication;
mod resources;

#[test]
fn library_durability_enrich_preserves_first_match_scope_order_and_canonical_digest() {
    let fixture = fixture();
    let archived_root = fixture.a.to_string();
    fixture.db.writer.run(move |connection| {
        for number in [17_u128, 23] {
            let author = Uuid::from_u128(number).to_string();
            let mutation = Uuid::from_u128(number + 1).to_string();
            connection.execute("INSERT INTO sync_origin_cursors(origin_device_id,origin_seq,last_mutation_id) VALUES(?1,3,?2)",params![author,mutation]).map_err(storage)?;
            connection.execute("INSERT INTO archived_sync_origin_cursors(context_root,origin_device_id,origin_seq,last_mutation_id) VALUES(?1,?2,3,?3)",params![archived_root,author,mutation]).map_err(storage)?;
        }
        Ok(())
    }).unwrap();
    for root in [fixture.a, fixture.b] {
        let exact = fixture
            .db
            .with_reader(|c| export_sync_state(c, root))
            .unwrap();
        assert!(
            exact.len() >= 3,
            "exercise multiple new facts in export order"
        );
        let other_root = if root == fixture.a {
            fixture.b
        } else {
            fixture.a
        };
        let other = fixture
            .db
            .with_reader(|c| export_sync_state(c, other_root))
            .unwrap();
        let target = exact
            .iter()
            .find(|s| s.kind == StateKind::Confirmed)
            .unwrap();
        let other_scope = other
            .iter()
            .find(|s| s.kind == StateKind::Confirmed)
            .unwrap()
            .clone();
        let mut stale = target.clone();
        let mut payload = payload_of(&stale);
        payload["payload"]["title"] = json!("old in batch");
        stale.payload = payload.into();
        let mut duplicate = stale.clone();
        let mut payload = payload_of(&duplicate);
        payload["payload"]["title"] = json!("second match stays untouched");
        duplicate.payload = payload.into();
        let same_id_other_kind =
            DurableStateChange::new(StateKind::Claim, target.id, json!({"claim":"kept"}));
        let same_kind_other_id =
            DurableStateChange::new(target.kind, Uuid::new_v4(), json!({"evidence":"kept"}));
        let mut actual = LibraryBatch::new(
            Uuid::new_v4(),
            crate::domain::library::LibraryId::from_uuid(Uuid::new_v4()),
            ChangeOrigin::Recovery,
            vec![],
        );
        actual.state = vec![
            same_id_other_kind.clone(),
            stale,
            other_scope.clone(),
            duplicate.clone(),
            same_kind_other_id.clone(),
        ];
        let mut reference = actual.clone();
        // Frozen reference behavior: only the first original match is replaced;
        // unseen export facts append in exact export order.
        for fact in &exact {
            if let Some(existing) = reference
                .state
                .iter_mut()
                .find(|s| s.kind == fact.kind && s.id == fact.id)
            {
                *existing = fact.clone();
            } else {
                reference.state.push(fact.clone());
            }
        }
        fixture
            .db
            .with_reader(|c| enrich_recovery_batch(c, root, &mut actual))
            .unwrap();
        assert_eq!(actual.state, reference.state);
        assert_eq!(actual.digest().unwrap(), reference.digest().unwrap());
        assert_eq!(actual.state[0], same_id_other_kind);
        assert_eq!(actual.state[1], *target);
        assert_eq!(actual.state[2], other_scope);
        assert_eq!(actual.state[3], duplicate);
        assert_eq!(actual.state[4], same_kind_other_id);
        assert_eq!(
            &actual.state[5..],
            exact
                .iter()
                .filter(|s| s.kind != target.kind || s.id != target.id)
                .cloned()
                .collect::<Vec<_>>()
        );
    }
}
