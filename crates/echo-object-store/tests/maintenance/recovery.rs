use crate::harness::server::{Action, BASE_EPOCH};
use crate::harness::{Harness, NOW};
use echo_core::application::object_store::maintenance::{
    recheck_after_generation, recover_interrupted, recover_latest, CleanupOptions,
    CleanupSelection, MaintenanceError, StopReason,
};
use echo_core::application::object_store::{Catalog, Change};
use echo_core::application::ports::object_store::{Condition, Snapshot, StoreError, VersionStore};
use echo_core::domain::object_store::{
    blob_key, Digest, Head, Kind, MaintenancePurpose, Mode, ObjectKey, Outcome, ProtocolError,
    Receipt, Record, Resource, ResourceKind,
};
use std::collections::BTreeSet;
use uuid::Uuid;

#[test]
#[allow(clippy::too_many_lines)] // One T12 late upload, late delete and recovery sequence.
fn interrupted_cleanup_late_upload_and_late_delete_cannot_touch_new_references() {
    let mut h = Harness::new();
    let space = h.space();
    let song_keep = Uuid::new_v4();
    let song_old = Uuid::new_v4();
    let keep = h.upload(b"keep-content", space, vec![song_keep]);
    let old = h.upload(b"old-content", space, vec![song_old]);
    h.publish([
        Change::from(Harness::resource_record(keep.clone())),
        Change::from(Harness::resource_record(old.clone())),
        Change::from(Harness::song(song_keep, keep.digest, "media/keep.flac")),
        Change::from(Harness::song(song_old, old.digest, "media/old.flac")),
    ]);
    let old_version = h.head.version + 1;
    h.publish([
        Change::Remove(ObjectKey::uuid(Kind::Song, song_old)),
        Change::Remove(ObjectKey::resource(old.digest)),
        Change::from(Record::Tombstone {
            target: Kind::Song,
            object_id: song_old,
            writer_id: h.writer_id,
            deleted_version: old_version,
        }),
    ]);

    let probe = "probe/old".to_owned();
    h.server.seed_at(&probe, b"old-probe", BASE_EPOCH);
    let upload_bytes = b"late-upload-content";
    let old_upload_key = blob_key(space, Digest::of(upload_bytes));
    h.server
        .seed_upload(&old_upload_key, "old-upload", BASE_EPOCH);

    let options = CleanupOptions::new(NOW).with_batch_size(1);
    let preview = h.preview(&options).unwrap();
    assert!(
        preview.complete,
        "unexpected failure: {:?}",
        preview.failure
    );
    assert_eq!(preview.costs.incomplete_multipart.uploads, Some(1));
    assert!(preview
        .candidates
        .iter()
        .any(|candidate| candidate.key == old.key()));
    assert_eq!(preview.costs.incomplete_multipart.uploads, Some(1));
    assert_eq!(preview.costs.incomplete_multipart.bytes, None);
    assert!(!preview
        .orphans
        .iter()
        .any(|orphan| orphan.key == old_upload_key));
    let old_pages: BTreeSet<String> = preview
        .candidates
        .iter()
        .filter(|candidate| candidate.key.starts_with("pages/"))
        .map(|candidate| candidate.key.clone())
        .collect();
    assert!(!old_pages.is_empty());
    let old_publish_id = preview.root.publish_id;
    let old_space = preview.root.resource_space_id;

    let old_key = old.key();
    let probe_key = probe.clone();
    h.server.intercept(move |request| {
        if request.method == "DELETE" && request.key == old_key {
            return Action::DeferDelete;
        }
        if request.method == "DELETE" && request.key == probe_key {
            return Action::LoseResponse;
        }
        Action::Pass
    });
    let selection = CleanupSelection::Keys(BTreeSet::from([old.key(), probe]));
    let report = h.confirm(&options, &preview, &selection).unwrap();
    assert_eq!(report.stop, StopReason::Unknown);
    assert!(report.recovery_required);
    assert!(!report.released);
    assert_eq!(report.issued.len(), 2);
    assert_eq!(
        report.issued[0].result,
        echo_core::application::object_store::maintenance::DeleteResult::Deleted
    );
    assert_eq!(
        report.issued[1].result,
        echo_core::application::object_store::maintenance::DeleteResult::Unknown
    );
    assert_eq!(report.pending.len(), 1);
    assert_eq!(h.server.delete_requests().len(), 2);
    assert_eq!(h.snapshot().head.mode, Mode::Maintenance);

    let mut huge_now = options;
    huge_now.now_epoch_secs = u64::MAX;
    assert!(matches!(
        h.confirm(&huge_now, &preview, &CleanupSelection::AllReclaimable),
        Err(MaintenanceError::RecoveryRequired)
    ));
    assert_eq!(h.server.delete_requests().len(), 2);

    let exit = recover_latest(&h.writer).unwrap();
    assert_eq!(exit.purpose, MaintenancePurpose::Cleanup);
    assert_ne!(exit.resource_space_id, old_space);
    assert_ne!(exit.publish_id, old_publish_id);
    let new_space = exit.resource_space_id;
    h.reload().unwrap();
    assert_eq!(h.head.resource_space_id, new_space);

    let new_song = Uuid::new_v4();
    let new_ref = h.upload(b"old-content", new_space, vec![new_song]);
    let upload_song = Uuid::new_v4();
    let upload_ref = h.upload(upload_bytes, new_space, vec![upload_song]);
    assert_eq!(new_ref.key(), blob_key(new_space, new_ref.digest));
    assert_ne!(new_ref.key(), old.key());
    assert_ne!(upload_ref.key(), old_upload_key);
    let reachable_before: BTreeSet<String> = h
        .head
        .indexes
        .iter()
        .flat_map(|index| {
            let mut keys = vec![index.page.key.clone()];
            if let Some(parsed) = h.catalog.index(index.kind) {
                keys.extend(parsed.ranges.iter().map(|range| range.page.key.clone()));
            }
            keys
        })
        .collect();
    h.publish([
        Change::from(Harness::resource_record(new_ref.clone())),
        Change::from(Harness::song(new_song, new_ref.digest, "media/new.flac")),
        Change::from(Harness::resource_record(upload_ref.clone())),
        Change::from(Harness::song(
            upload_song,
            upload_ref.digest,
            "media/upload.flac",
        )),
    ]);

    let keep_record = h
        .catalog
        .get(ObjectKey::resource(keep.digest))
        .expect("locked-root reachable resource");
    assert_eq!(keep_record, &Harness::resource_record(keep.clone()));
    assert_eq!(keep.key(), blob_key(space, keep.digest));
    assert_eq!(h.read(&keep), b"keep-content");

    let next = h.head.next().unwrap();
    let forbidden = Resource {
        digest: Digest::of(b"forbidden-old-space"),
        byte_len: 20,
        resource_space_id: old_space,
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![Uuid::new_v4()],
    };
    assert!(matches!(
        h.catalog.prepare(
            &h.writer,
            next,
            [Change::from(Harness::resource_record(forbidden))]
        ),
        Err(StoreError::Protocol(ProtocolError::Reference))
    ));

    assert!(h
        .server
        .finish_upload(&old_upload_key, "old-upload", upload_bytes));
    assert_eq!(
        h.server.get(&old_upload_key).as_deref(),
        Some(&upload_bytes[..])
    );
    assert_eq!(h.read(&upload_ref), upload_bytes);
    assert_eq!(h.read(&new_ref), b"old-content");

    let removed = h.server.flush_deferred_deletes();
    assert_eq!(removed, vec![old.key()]);
    assert!(h.server.get(&old.key()).is_none());
    assert_eq!(h.read(&new_ref), b"old-content");
    assert_eq!(h.read(&upload_ref), upload_bytes);
    assert_eq!(h.read(&keep), b"keep-content");
    assert!(h.server.get(&old_upload_key).is_some());

    let new_pages: BTreeSet<String> = h
        .head
        .indexes
        .iter()
        .flat_map(|index| {
            let mut keys = vec![index.page.key.clone()];
            if let Some(parsed) = h.catalog.index(index.kind) {
                keys.extend(parsed.ranges.iter().map(|range| range.page.key.clone()));
            }
            keys
        })
        .collect();
    let prefix = format!("pages/{}/", h.head.publish_id);
    let added: Vec<&String> = new_pages.difference(&reachable_before).collect();
    assert!(!added.is_empty());
    assert!(added.iter().all(|key| key.starts_with(&prefix)));
    assert!(new_pages.is_disjoint(&old_pages));
    assert_ne!(h.head.publish_id, old_publish_id);
    assert_eq!(h.server.delete_requests().len(), 2);
}

#[test]
fn explicit_recovery_rejects_stale_observations_and_cannot_be_repeated() {
    let mut h = Harness::new();
    h.orphan_fixture();
    h.server.seed_at("probe/old", b"probe", BASE_EPOCH);
    let options = CleanupOptions::new(NOW).with_batch_size(1);
    let preview = h.preview(&options).unwrap();
    let before = h.snapshot();
    h.server.intercept(|request| match request.method.as_str() {
        "DELETE" => Action::LoseResponse,
        _ => Action::Pass,
    });
    let report = h
        .confirm(&options, &preview, &CleanupSelection::AllReclaimable)
        .unwrap();
    assert!(report.recovery_required);
    let maintenance = h.snapshot();
    assert_eq!(maintenance.head.mode, Mode::Maintenance);
    assert!(matches!(
        recover_interrupted(&h.writer, &before),
        Err(MaintenanceError::Invalid { .. })
    ));
    let wrong = Snapshot {
        head: maintenance.head.clone(),
        token: "\"wrong-token\"".into(),
    };
    assert!(matches!(
        recover_interrupted(&h.writer, &wrong),
        Err(MaintenanceError::StaleRoot)
    ));
    assert_eq!(h.snapshot().token, maintenance.token);
    let exit = recover_interrupted(&h.writer, &maintenance).unwrap();
    assert_eq!(exit.version, maintenance.head.version + 1);
    assert_ne!(exit.resource_space_id, maintenance.head.resource_space_id);
    assert!(matches!(
        recover_interrupted(&h.writer, &maintenance),
        Err(MaintenanceError::StaleRoot)
    ));
    assert_eq!(h.snapshot().head.mode, Mode::Normal);
}

#[test]
#[allow(clippy::too_many_lines)] // Generation change, old endpoint recheck and rollback.
fn generation_change_recheck_reports_resurrected_identities_and_rejects_rollback() {
    let mut h = Harness::new();
    let space = h.space();
    let song_id = Uuid::new_v4();
    let audio = h.upload(b"generation-one-audio", space, vec![song_id]);
    h.publish([
        Change::from(Harness::resource_record(audio.clone())),
        Change::from(Harness::song(song_id, audio.digest, "media/g1.flac")),
    ]);
    let deleted_version = h.head.version + 1;
    h.publish([
        Change::Remove(ObjectKey::uuid(Kind::Song, song_id)),
        Change::Remove(ObjectKey::resource(audio.digest)),
        Change::from(Record::Tombstone {
            target: Kind::Song,
            object_id: song_id,
            writer_id: h.writer_id,
            deleted_version,
        }),
    ]);
    let old_catalog = Catalog::load(&h.writer).unwrap();
    let old_preview = h.preview(&CleanupOptions::new(NOW)).expect("old preview");
    assert!(old_preview.complete);
    let old_generation = h.head.generation;

    let mut generation_initial = Head::initial(h.library_id, h.writer_id);
    generation_initial.generation = old_generation + 1;
    generation_initial.version = 2;
    generation_initial.resource_space_id = Uuid::new_v4();
    let current = h.snapshot();
    let token = h
        .writer
        .publish(Condition::Match(&current.token), &generation_initial)
        .unwrap();
    let mut generation_catalog = Catalog::read(
        &h.writer,
        Snapshot {
            head: generation_initial.clone(),
            token,
        },
    )
    .unwrap();
    let mut generation_normal = generation_initial.next().unwrap();
    generation_normal.mode = Mode::Normal;
    generation_normal.initial_publish.complete = true;
    generation_normal.receipts.push(Receipt {
        writer_id: h.writer_id,
        batch_id: 1,
        intent_hash: Digest::of(b"generation-two"),
        result: Outcome::Applied,
        result_version: generation_normal.version,
    });
    let new_space = generation_initial.resource_space_id;
    let resurrected_audio = h.upload(b"generation-two-audio", new_space, vec![song_id]);
    let prepared = generation_catalog
        .prepare(
            &h.writer,
            generation_normal,
            [
                Change::from(Harness::resource_record(resurrected_audio)),
                Change::from(Harness::song(
                    song_id,
                    Digest::of(b"generation-two-audio"),
                    "media/g2.flac",
                )),
            ],
        )
        .unwrap();
    prepared
        .publish(&mut generation_catalog, &h.writer)
        .unwrap();
    let latest = h.snapshot();
    assert_eq!(latest.head.generation, old_generation + 1);

    assert!(matches!(
        h.confirm(
            &CleanupOptions::new(NOW),
            &old_preview,
            &CleanupSelection::AllReclaimable
        ),
        Err(MaintenanceError::GenerationChanged)
    ));
    assert!(h.server.delete_requests().is_empty());

    let rechecked = recheck_after_generation(&h.writer, &old_catalog).unwrap();
    assert!(rechecked.generation_changed);
    assert!(rechecked.requires_review());
    let identity = ObjectKey::uuid(Kind::Song, song_id);
    assert!(rechecked.previous_terminated.contains(&identity));
    assert!(rechecked.resurrected.contains(&identity));
    assert!(matches!(
        rechecked.catalog.get(identity),
        Some(Record::Song { .. })
    ));
    assert_eq!(rechecked.head().generation, old_generation + 1);
    assert_eq!(old_catalog.snapshot().head.generation, old_generation);

    let mut rollback = Harness::new();
    rollback.publish([]);
    let old_bytes = rollback.server.get("head.json").unwrap();
    rollback.publish([]);
    let old_snapshot = Catalog::load(&rollback.writer).unwrap();
    rollback.server.replace("head.json", &old_bytes);
    assert!(matches!(
        recheck_after_generation(&rollback.writer, &old_snapshot),
        Err(MaintenanceError::Protocol(ProtocolError::Transition))
    ));
}
