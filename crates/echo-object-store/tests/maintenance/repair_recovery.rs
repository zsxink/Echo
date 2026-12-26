//! Repair recovery, abandonment, explicit cleanup, credential capability,
//! re-registration guards and consumer retry after a repaired 404.
use super::harness::{repair_source, Harness, NOW};
use super::repair::{no_deletes, Fixture};
use echo_core::application::object_store::maintenance::{
    CleanupSelection, RepairAction, RepairOutcome, RepairPause, RepairReason, RepairStatus,
    RepairStop,
};
use echo_core::application::object_store::{Catalog, Change};
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_core::application::ports::object_store::{ContentStore, Start, StoreError};
use echo_core::domain::object_store::{
    blob_key, Digest, Kind, ObjectKey, Outcome, ProtocolError, Receipt, Record, Resource,
};
use std::collections::BTreeSet;
use std::io::Read;
use uuid::Uuid;

fn repair_missing(f: &mut Fixture, bytes: &[u8], path: &str) -> (Resource, RepairOutcome) {
    let (resource, _) = f.publish_audio(bytes, path);
    f.h.server.remove(&resource.key());
    f.originals.write(path, bytes);
    let failure = f.h.failure(&resource, RepairReason::Missing);
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source(path)))
        .unwrap();
    assert_eq!(inspection.action, RepairAction::Repair);
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source(path)))
        .unwrap();
    assert!(matches!(
        outcome.status,
        RepairStatus::Repaired { created: true }
    ));
    (resource, outcome)
}

#[test]
fn abandon_leaves_unpublished_object_for_explicit_cleanup() {
    let mut f = Fixture::new();
    let bytes = b"abandoned-repair-1";
    let (resource, _) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    let old_space = resource.resource_space_id;
    f.h.server.remove(&old_key);
    f.originals.write("media/song.flac", bytes);
    let failure = f.h.failure(&resource, RepairReason::Missing);
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/song.flac")))
        .unwrap();
    let mut head_puts = 0u32;
    f.h.server.intercept(move |request| {
        if request.method == "PUT" && request.key == "head.json" {
            head_puts += 1;
            if head_puts == 2 {
                return crate::harness::server::Action::Status(403);
            }
        }
        crate::harness::server::Action::Pass
    });
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(
        outcome.status,
        RepairStatus::Paused(RepairPause::PermissionDenied)
    );
    let session = outcome.session.unwrap();
    assert!(f.h.server.get(&session.target_key).is_some());
    f.h.server
        .intercept(|_| crate::harness::server::Action::Pass);
    f.h.server.reset_log();
    let exit = f.repair().abandon(&session).unwrap();
    assert_eq!(exit.previous_resource_space_id, old_space);
    assert_ne!(exit.resource_space_id, old_space);
    assert_ne!(exit.resource_space_id, session.resource_space_id);
    let abandoned = f.h.snapshot();
    assert_eq!(
        abandoned.head.mode,
        echo_core::domain::object_store::Mode::Normal
    );
    assert_eq!(abandoned.head.resource_space_id, exit.resource_space_id);
    assert_eq!(
        f.h.server.get(&session.target_key).as_deref(),
        Some(&bytes[..]),
        "unpublished target object stays for explicit cleanup"
    );
    assert!(f.h.server.get(&old_key).is_none());
    no_deletes(&f.h);
    f.h.reload().unwrap();
    assert!(f
        .h
        .catalog
        .get(ObjectKey::resource(resource.digest))
        .is_some_and(
            |record| matches!(record, Record::Resource { resource } if resource.key() == old_key)
        ));

    // Restore the old referenced object so cleanup preflight is complete; the
    // unpublished repair object is still the only reclaimable target here.
    f.h.server.seed(&old_key, bytes);
    let options = Harness::options(NOW);
    let preview = f.h.preview(&options).unwrap();
    assert!(preview.complete);
    assert!(preview
        .candidates
        .iter()
        .any(|candidate| candidate.key == session.target_key));
    let selection = CleanupSelection::Keys(BTreeSet::from([session.target_key.clone()]));
    f.h.server.reset_log();
    let report = f.h.confirm(&options, &preview, &selection).unwrap();
    assert_eq!(
        report.stop,
        echo_core::application::object_store::maintenance::StopReason::Completed
    );
    assert_eq!(report.issued.len(), 1);
    assert_eq!(report.issued[0].key, session.target_key);
    assert_eq!(f.h.server.delete_requests().len(), 1);
    assert!(f.h.server.get(&session.target_key).is_none());
    let cleaned = f.h.snapshot();
    assert_ne!(
        cleaned.head.resource_space_id,
        abandoned.head.resource_space_id
    );
    assert_eq!(f.h.server.get(&old_key).as_deref(), Some(&bytes[..]));
}

#[test]
fn old_space_cannot_be_reregistered_and_late_delete_only_hits_old_key() {
    let mut f = Fixture::new();
    let bytes = b"late-delete-audio";
    let (resource, _) = repair_missing(&mut f, bytes, "media/song.flac");
    f.h.reload().unwrap();
    let old_key = resource.key();
    let old_space = resource.resource_space_id;
    let repaired =
        f.h.catalog
            .get(ObjectKey::resource(resource.digest))
            .unwrap();
    let Record::Resource { resource: repaired } = repaired else {
        panic!("repaired resource is missing");
    };
    let new_space = repaired.resource_space_id;
    assert_ne!(new_space, old_space);

    let snapshot = f.h.snapshot();
    let catalog = Catalog::read(&f.h.writer, snapshot).unwrap();
    let mut next = catalog.snapshot().head.next().unwrap();
    next.receipts.push(Receipt {
        writer_id: Uuid::new_v4(),
        batch_id: 1,
        intent_hash: Digest::of(b"reregister-old-space"),
        result: Outcome::Applied,
        result_version: next.version,
    });
    let stale = Resource {
        resource_space_id: old_space,
        ..repaired.clone()
    };
    let rejected = catalog.prepare(
        &f.h.writer,
        next,
        [Change::from(Record::Resource { resource: stale })],
    );
    assert!(matches!(
        rejected,
        Err(StoreError::Protocol(ProtocolError::Reference))
    ));

    f.h.server
        .seed_upload(&old_key, "late-upload", crate::harness::server::BASE_EPOCH);
    assert!(f
        .h
        .server
        .finish_upload(&old_key, "late-upload", b"late-old-upload-bytes"));
    assert_eq!(f.h.read(repaired), bytes);
    assert_eq!(
        f.h.server.get(&old_key).as_deref(),
        Some(&b"late-old-upload-bytes"[..])
    );

    let options = Harness::options(NOW);
    let preview = f.h.preview(&options).unwrap();
    assert!(preview.complete);
    assert!(preview
        .candidates
        .iter()
        .any(|candidate| candidate.key == old_key));
    f.h.server.intercept(|request| {
        if request.method == "DELETE" {
            crate::harness::server::Action::DeferDelete
        } else {
            crate::harness::server::Action::Pass
        }
    });
    let report =
        f.h.confirm(
            &options,
            &preview,
            &CleanupSelection::Keys(BTreeSet::from([old_key.clone()])),
        )
        .unwrap();
    assert_eq!(report.issued.len(), 1);
    assert!(f.h.server.get(&old_key).is_some());
    assert_eq!(
        f.h.read(repaired),
        bytes,
        "late delete never touches the new key"
    );
    let removed = f.h.server.flush_deferred_deletes();
    assert_eq!(removed, vec![old_key.clone()]);
    assert!(f.h.server.get(&old_key).is_none());
    assert_eq!(f.h.read(repaired), bytes);
    assert_ne!(f.h.snapshot().head.resource_space_id, new_space);
}

#[test]
fn repair_does_not_depend_on_cleanup_preflight_or_listing() {
    let mut f = Fixture::new();
    let bytes = b"no-preflight-audio";
    let (resource, _) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    f.h.server.remove(&old_key);
    f.originals.write("media/song.flac", bytes);
    let options = Harness::options(NOW);
    let preview = f.h.preview(&options).unwrap();
    assert!(
        !preview.complete,
        "cleanup preflight must fail on the missing object"
    );
    f.h.server.intercept(|request| {
        if request.key.is_empty() {
            crate::harness::server::Action::Status(403)
        } else {
            crate::harness::server::Action::Pass
        }
    });
    let failure = f.h.failure(&resource, RepairReason::Missing);
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/song.flac")))
        .unwrap();
    f.h.server.reset_log();
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert!(matches!(
        outcome.status,
        RepairStatus::Repaired { created: true }
    ));
    let repaired = outcome.resource.unwrap();
    assert_eq!(f.h.read(&repaired), bytes);
    assert!(
        f.h.server
            .requests()
            .iter()
            .all(|request| !request.key.is_empty()),
        "repair never lists the bucket"
    );
    no_deletes(&f.h);
}

#[test]
fn writer_credential_without_delete_permission_preserves_receipts_and_other_keys() {
    let mut f = Fixture::new();
    let bytes_a = b"writer-a-audio-16";
    let (resource_a, song_a) = f.publish_audio(bytes_a, "media/a.flac");
    let old_key = resource_a.key();
    let writer_b = Uuid::new_v4();
    let bytes_b = b"writer-b-audio-16";
    let song_b = Uuid::new_v4();
    let resource_b = f.h.upload(bytes_b, f.h.space(), vec![song_b]);
    let resource_b_key = resource_b.key();
    let old_head_space = f.h.space();
    f.h.publish_as(
        writer_b,
        1,
        [
            Change::from(Harness::resource_record(resource_b.clone())),
            Change::from(Harness::song(song_b, resource_b.digest, "media/b.flac")),
        ],
    );
    f.h.server.remove(&old_key);
    f.originals.write("media/a.flac", bytes_a);
    let before = f.h.snapshot();
    assert_eq!(
        MaintenanceStore::delete_object(&f.h.writer, &old_key, "\"token\""),
        Err(StoreError::Denied),
        "repair credential has no original delete permission"
    );
    assert!(f.h.server.delete_requests().is_empty());
    let failure = f.h.failure(&resource_a, RepairReason::Missing);
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/a.flac")))
        .unwrap();
    f.h.server.reset_log();
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/a.flac")))
        .unwrap();
    assert!(matches!(
        outcome.status,
        RepairStatus::Repaired { created: true }
    ));
    f.h.reload().unwrap();
    let after = f.h.snapshot();
    assert_eq!(after.head.receipts, before.head.receipts);
    assert_eq!(
        after
            .head
            .indexes
            .iter()
            .filter(|index| index.kind != Kind::Resource)
            .collect::<Vec<_>>(),
        before
            .head
            .indexes
            .iter()
            .filter(|index| index.kind != Kind::Resource)
            .collect::<Vec<_>>()
    );
    assert_ne!(
        after
            .head
            .indexes
            .iter()
            .find(|index| index.kind == Kind::Resource),
        before
            .head
            .indexes
            .iter()
            .find(|index| index.kind == Kind::Resource)
    );
    let repaired_a = outcome.resource.unwrap();
    assert_eq!(repaired_a.digest, resource_a.digest);
    assert_eq!(repaired_a.byte_len, resource_a.byte_len);
    assert_eq!(repaired_a.songs, vec![song_a]);
    assert_ne!(repaired_a.key(), old_key);
    assert_eq!(f.h.read(&repaired_a), bytes_a);
    assert_eq!(
        f.h.catalog.get(ObjectKey::resource(resource_b.digest)),
        Some(&Record::Resource {
            resource: resource_b.clone()
        })
    );
    assert_eq!(resource_b.key(), resource_b_key);
    assert_eq!(resource_b.resource_space_id, old_head_space);
    assert_ne!(f.h.space(), old_head_space);
    assert_eq!(f.h.read(&resource_b), bytes_b);
    let requests = f.h.server.requests();
    assert!(requests.iter().all(|request| request.method != "HEAD"));
    assert!(requests
        .iter()
        .all(|request| !request.key.starts_with("claims/")));
    assert!(f.h.server.delete_requests().is_empty());
}

#[test]
fn consumer_404_then_repair_and_offline_retry_resolves_new_key() {
    let mut f = Fixture::new();
    let bytes = b"consumer-retry-16";
    let (resource, _) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    f.h.server.remove(&old_key);
    f.originals.write("media/song.flac", bytes);
    let consumer = f.h.server.client();
    let first = Catalog::load(&consumer).unwrap();
    let old_resource = match first.get(ObjectKey::resource(resource.digest)).unwrap() {
        Record::Resource { resource } => resource.clone(),
        _ => panic!("resource record missing"),
    };
    assert_eq!(old_resource.key(), old_key);
    assert_eq!(
        consumer.open(&old_resource, Start::Beginning).err(),
        Some(StoreError::Missing),
        "consumer sees the missing original"
    );
    let retained = RepairFailureForConsumer::capture(&first, &old_resource, RepairReason::Missing);
    assert_eq!(retained.physical_key, old_key);
    assert_eq!(retained.root_version, first.snapshot().head.version);

    let inspection = f
        .repair()
        .inspect(&retained, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(inspection.action, RepairAction::Repair);
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert!(matches!(
        outcome.status,
        RepairStatus::Repaired { created: true }
    ));
    // The repairing device is now offline; only the consumer client remains.
    f.h.server.reset_log();
    let next = Catalog::load(&consumer).unwrap();
    let new_resource = match next.get(ObjectKey::resource(resource.digest)).unwrap() {
        Record::Resource { resource } => resource.clone(),
        _ => panic!("repaired resource record missing"),
    };
    assert_ne!(
        new_resource.resource_space_id,
        old_resource.resource_space_id
    );
    assert_ne!(new_resource.key(), old_key);
    let mut stream = consumer
        .open(&new_resource, Start::Beginning)
        .expect("consumer resolves the current physical key");
    let mut downloaded = Vec::new();
    stream.reader.read_to_end(&mut downloaded).unwrap();
    assert_eq!(downloaded, bytes);
    let blob_gets: Vec<_> =
        f.h.server
            .requests()
            .into_iter()
            .filter(|request| request.method == "GET" && request.key.starts_with("blobs/"))
            .collect();
    assert_eq!(blob_gets.len(), 1, "only the targeted object is fetched");
    assert_eq!(blob_gets[0].key, new_resource.key());
    assert!(f
        .h
        .server
        .requests()
        .iter()
        .all(|request| request.method != "HEAD"));
    no_deletes(&f.h);

    let after = f
        .repair()
        .inspect(&retained, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(after.action, RepairAction::ReuseExisting);
    assert_eq!(after.resource.unwrap().key(), new_resource.key());
}

struct RepairFailureForConsumer;

impl RepairFailureForConsumer {
    fn capture(
        catalog: &Catalog,
        resource: &Resource,
        reason: RepairReason,
    ) -> echo_core::domain::object_store::repair::RepairFailure {
        let head = &catalog.snapshot().head;
        echo_core::domain::object_store::repair::RepairFailure::for_resource(
            head.library_id,
            head.generation,
            head.version,
            resource,
            reason,
        )
        .unwrap()
    }
}

#[test]
fn unindexed_orphan_requires_explicit_rotation_before_normal_republish() {
    let mut f = Fixture::new();
    let space = f.h.space();
    let bytes = b"orphan-rotation-audio";
    let digest = Digest::of(bytes);
    let old_key = blob_key(space, digest);
    f.h.server.seed(&old_key, b"bad-orphan-bytes");
    let song_id = Uuid::new_v4();
    let orphan = Resource {
        digest,
        byte_len: bytes.len() as u64,
        resource_space_id: space,
        kind: echo_core::domain::object_store::ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![song_id],
    };
    let failure = f.h.failure(&orphan, RepairReason::Corrupt);
    f.originals.write("media/orphan.flac", bytes);
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/orphan.flac")))
        .unwrap();
    assert_eq!(
        inspection.action,
        RepairAction::Stop(RepairStop::NotIndexed)
    );
    let stopped = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/orphan.flac")))
        .unwrap();
    assert_eq!(
        stopped.status,
        RepairStatus::Stopped(RepairStop::NotIndexed)
    );
    assert!(f.h.catalog.get(ObjectKey::resource(digest)).is_none());
    assert_eq!(
        f.h.server.get(&old_key).as_deref(),
        Some(&b"bad-orphan-bytes"[..])
    );

    let options = Harness::options(NOW);
    let preview = f.h.preview(&options).unwrap();
    assert!(preview.complete);
    let report =
        f.h.confirm(&options, &preview, &CleanupSelection::Keys(BTreeSet::new()))
            .unwrap();
    assert_eq!(report.issued.len(), 0);
    assert!(f.h.server.delete_requests().is_empty());
    f.h.reload().unwrap();
    let rotated = f.h.snapshot();
    assert_ne!(rotated.head.resource_space_id, space);
    assert_eq!(
        f.h.server.get(&old_key).as_deref(),
        Some(&b"bad-orphan-bytes"[..])
    );

    let new_space = rotated.head.resource_space_id;
    let resource = f.h.upload(bytes, new_space, vec![song_id]);
    assert_eq!(resource.key(), blob_key(new_space, digest));
    f.h.publish([
        Change::from(Harness::resource_record(resource.clone())),
        Change::from(Harness::song(song_id, digest, "media/orphan.flac")),
    ]);
    assert_eq!(f.h.read(&resource), bytes);
    assert_eq!(
        f.h.server.get(&old_key).as_deref(),
        Some(&b"bad-orphan-bytes"[..]),
        "old orphan was never registered or deleted by repair"
    );
    f.h.reload().unwrap();
    assert_eq!(
        f.h.catalog.get(ObjectKey::resource(digest)),
        Some(&Record::Resource {
            resource: resource.clone()
        })
    );
    assert_ne!(resource.resource_space_id, space);
}
