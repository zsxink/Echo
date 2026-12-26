//! Repair fault injection: lost responses, permission loss, lost maintenance,
//! concurrent writes/revocations and mutual exclusion with cleanup.
use super::harness::{repair_source, Harness, NOW};
use super::repair::{no_deletes, Fixture};
use echo_core::application::object_store::maintenance::{
    acquire_lock, recover_latest, CleanupSelection, MaintenanceError, RepairOutcome, RepairPause,
    RepairStatus, RepairStop,
};
use echo_core::application::object_store::{Catalog, Change};
use echo_core::domain::object_store::{
    Digest, Document, Head, Kind, MaintenancePurpose, Mode, ObjectKey, Outcome, Receipt, Record,
};
use uuid::Uuid;

fn raced_normal_head(
    h: &Harness,
    writer_id: Uuid,
    batch_id: u64,
    changes: Vec<Change>,
) -> (Head, Vec<u8>) {
    let snapshot = h.snapshot();
    let catalog = Catalog::read(&h.writer, snapshot).unwrap();
    let mut next = catalog.snapshot().head.next().unwrap();
    next.receipts.retain(|prior| prior.writer_id != writer_id);
    next.receipts.push(Receipt {
        writer_id,
        batch_id,
        intent_hash: Digest::of(format!("race-{writer_id}-{batch_id}").as_bytes()),
        result: Outcome::Applied,
        result_version: next.version,
    });
    let prepared = catalog.prepare(&h.writer, next, changes).unwrap();
    let head = prepared.candidate().clone();
    let bytes = head.encode().unwrap();
    (head, bytes)
}

fn assert_paused(
    outcome: &RepairOutcome,
    pause: RepairPause,
) -> &echo_core::application::object_store::maintenance::RepairSession {
    assert_eq!(outcome.status, RepairStatus::Paused(pause));
    outcome
        .session
        .as_ref()
        .expect("paused repair retains session")
}

#[test]
fn lost_response_on_exit_publish_reconciles_without_duplicate_create() {
    let mut f = Fixture::new();
    let bytes = b"lost-exit-response";
    let (resource, _) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    f.h.server.remove(&old_key);
    f.originals.write("media/song.flac", bytes);
    let failure = f.h.failure(
        &resource,
        echo_core::application::object_store::maintenance::RepairReason::Missing,
    );
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/song.flac")))
        .unwrap();
    let mut head_puts = 0u32;
    f.h.server.intercept(move |request| {
        if request.method == "PUT" && request.key == "head.json" {
            head_puts += 1;
            if head_puts == 2 {
                return crate::harness::server::Action::LoseResponse;
            }
        }
        crate::harness::server::Action::Pass
    });
    f.h.server.reset_log();
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert!(matches!(
        outcome.status,
        RepairStatus::Repaired { created: true }
    ));
    assert!(outcome.exit.is_some());
    let repaired = outcome.resource.unwrap();
    assert_eq!(f.h.read(&repaired), bytes);
    let requests = f.h.server.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.method == "PUT" && request.key == "head.json")
            .count(),
        2
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.method == "PUT" && request.key == repaired.key())
            .count(),
        1
    );
    no_deletes(&f.h);
}

#[test]
fn lost_response_on_create_is_read_back_and_reused() {
    let mut f = Fixture::new();
    let bytes = b"lost-create-response";
    let (resource, _) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    f.h.server.remove(&old_key);
    f.originals.write("media/song.flac", bytes);
    let failure = f.h.failure(
        &resource,
        echo_core::application::object_store::maintenance::RepairReason::Missing,
    );
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/song.flac")))
        .unwrap();
    let mut blob_puts = 0u32;
    f.h.server.intercept(move |request| {
        if request.method == "PUT" && request.key.starts_with("blobs/") {
            blob_puts += 1;
            if blob_puts == 1 {
                return crate::harness::server::Action::LoseResponse;
            }
        }
        crate::harness::server::Action::Pass
    });
    f.h.server.reset_log();
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(outcome.status, RepairStatus::Repaired { created: false });
    let repaired = outcome.resource.unwrap();
    assert_eq!(f.h.read(&repaired), bytes);
    assert_eq!(
        f.h.server
            .requests()
            .iter()
            .filter(|request| request.method == "PUT" && request.key.starts_with("blobs/"))
            .count(),
        1,
        "ambiguous create must be reconciled by reading back, not retried"
    );
    no_deletes(&f.h);
}

#[test]
fn permission_loss_on_create_pauses_then_resumes_with_same_identity() {
    let mut f = Fixture::new();
    let bytes = b"denied-create-audio";
    let (resource, _) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    f.h.server.remove(&old_key);
    f.originals.write("media/song.flac", bytes);
    let failure = f.h.failure(
        &resource,
        echo_core::application::object_store::maintenance::RepairReason::Missing,
    );
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/song.flac")))
        .unwrap();
    f.h.server.intercept(|request| {
        if request.method == "PUT" && request.key.starts_with("blobs/") {
            crate::harness::server::Action::Status(403)
        } else {
            crate::harness::server::Action::Pass
        }
    });
    f.h.server.reset_log();
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    let session = assert_paused(&outcome, RepairPause::PermissionDenied).clone();
    let locked = f.h.snapshot();
    assert_eq!(locked.head.mode, Mode::Maintenance);
    assert_eq!(locked.head.maintenance.unwrap().task_id, session.task_id);
    assert!(f.h.server.get(&session.target_key).is_none());
    assert_eq!(
        f.h.server
            .requests()
            .iter()
            .filter(|request| request.method == "PUT" && request.key == "head.json")
            .count(),
        1
    );
    no_deletes(&f.h);

    f.h.server
        .intercept(|_| crate::harness::server::Action::Pass);
    f.h.server.reset_log();
    let resumed = f
        .repair()
        .resume(&session, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert!(matches!(
        resumed.status,
        RepairStatus::Repaired { created: true }
    ));
    let repaired = resumed.resource.unwrap();
    assert_eq!(f.h.read(&repaired), bytes);
    assert_eq!(f.h.snapshot().head.mode, Mode::Normal);
    assert_eq!(
        f.h.server
            .requests()
            .iter()
            .filter(|request| request.method == "PUT" && request.key == repaired.key())
            .count(),
        1
    );
    no_deletes(&f.h);
}

#[test]
fn permission_loss_on_publish_resumes_without_duplicate_create() {
    let mut f = Fixture::new();
    let bytes = b"denied-publish-audio";
    let (resource, _) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    f.h.server.remove(&old_key);
    f.originals.write("media/song.flac", bytes);
    let failure = f.h.failure(
        &resource,
        echo_core::application::object_store::maintenance::RepairReason::Missing,
    );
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
    f.h.server.reset_log();
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    let session = assert_paused(&outcome, RepairPause::PermissionDenied).clone();
    assert_eq!(f.h.snapshot().head.mode, Mode::Maintenance);
    assert!(f.h.server.get(&session.target_key).is_some());
    let created =
        f.h.server
            .requests()
            .iter()
            .filter(|request| request.method == "PUT" && request.key == session.target_key)
            .count();
    assert_eq!(created, 1);

    f.h.server
        .intercept(|_| crate::harness::server::Action::Pass);
    f.h.server.reset_log();
    let resumed = f
        .repair()
        .resume(&session, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(resumed.status, RepairStatus::Repaired { created: false });
    assert_eq!(f.h.snapshot().head.mode, Mode::Normal);
    assert_eq!(
        f.h.server
            .requests()
            .iter()
            .filter(|request| request.method == "PUT" && request.key.starts_with("blobs/"))
            .count(),
        0,
        "resume must reuse the already-created target object"
    );
    assert_eq!(f.h.read(&resumed.resource.unwrap()), bytes);
    no_deletes(&f.h);
}

#[test]
fn lost_maintenance_during_publish_pauses_without_overwriting_root() {
    let mut f = Fixture::new();
    let bytes = b"lost-maintenance-audio";
    let (resource, _) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    f.h.server.remove(&old_key);
    f.originals.write("media/song.flac", bytes);
    let playlist_id = Uuid::new_v4();
    let (raced_head, raced_bytes) = raced_normal_head(
        &f.h,
        Uuid::new_v4(),
        1,
        vec![Change::from(Record::Playlist {
            playlist_id,
            name: "concurrent".into(),
            created_at: None,
            cover: None,
        })],
    );
    let failure = f.h.failure(
        &resource,
        echo_core::application::object_store::maintenance::RepairReason::Missing,
    );
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/song.flac")))
        .unwrap();
    let mut head_puts = 0u32;
    f.h.server.intercept(move |request| {
        if request.method == "PUT" && request.key == "head.json" {
            head_puts += 1;
            if head_puts == 2 {
                return crate::harness::server::Action::RaceKey(
                    "head.json".into(),
                    raced_bytes.clone(),
                );
            }
        }
        crate::harness::server::Action::Pass
    });
    f.h.server.reset_log();
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    let session = assert_paused(&outcome, RepairPause::LostMaintenance).clone();
    let current = f.h.snapshot();
    assert_eq!(
        current.head, raced_head,
        "repair must not overwrite the winner"
    );
    assert_eq!(current.head.mode, Mode::Normal);
    assert_eq!(current.head.version, raced_head.version);
    assert!(f.h.server.get(&session.target_key).is_some());
    assert!(f.h.server.get(&old_key).is_none());
    assert!(
        f.repair().abandon(&session).is_err(),
        "a lost maintenance task cannot be abandoned"
    );
    no_deletes(&f.h);
}

#[test]
fn concurrent_edit_before_lock_is_preserved() {
    let mut f = Fixture::new();
    let bytes = b"concurrent-edit-audio";
    let (resource, _) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    f.h.server.remove(&old_key);
    f.originals.write("media/song.flac", bytes);
    let playlist_id = Uuid::new_v4();
    let writer_b = Uuid::new_v4();
    let (raced_head, raced_bytes) = raced_normal_head(
        &f.h,
        writer_b,
        1,
        vec![Change::from(Record::Playlist {
            playlist_id,
            name: "concurrent".into(),
            created_at: None,
            cover: None,
        })],
    );
    let failure = f.h.failure(
        &resource,
        echo_core::application::object_store::maintenance::RepairReason::Missing,
    );
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/song.flac")))
        .unwrap();
    let mut head_puts = 0u32;
    f.h.server.intercept(move |request| {
        if request.method == "PUT" && request.key == "head.json" {
            head_puts += 1;
            if head_puts == 1 {
                return crate::harness::server::Action::RaceKey(
                    "head.json".into(),
                    raced_bytes.clone(),
                );
            }
        }
        crate::harness::server::Action::Pass
    });
    f.h.server.reset_log();
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert!(matches!(
        outcome.status,
        RepairStatus::Repaired { created: true }
    ));
    let current = f.h.snapshot();
    assert_eq!(current.head.version, raced_head.version + 2);
    assert!(current
        .head
        .receipts
        .iter()
        .any(|receipt| receipt.writer_id == writer_b && receipt.batch_id == 1));
    assert_eq!(
        current
            .head
            .receipts
            .iter()
            .filter(|receipt| receipt.writer_id == f.h.writer_id)
            .count(),
        1
    );
    f.h.reload().unwrap();
    assert_eq!(
        f.h.catalog
            .get(ObjectKey::uuid(Kind::Playlist, playlist_id)),
        Some(&Record::Playlist {
            playlist_id,
            name: "concurrent".into(),
            created_at: None,
            cover: None,
        })
    );
    assert_eq!(f.h.read(&outcome.resource.unwrap()), bytes);
    assert_eq!(
        f.h.server
            .requests()
            .iter()
            .filter(|request| request.method == "PUT" && request.key.starts_with("blobs/"))
            .count(),
        1
    );
    no_deletes(&f.h);
}

#[test]
fn concurrent_revocation_before_lock_stops_without_resurrecting() {
    let mut f = Fixture::new();
    let bytes = b"concurrently-revoked";
    let (resource, song_id) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    f.h.server.remove(&old_key);
    f.originals.write("media/song.flac", bytes);
    let failure = f.h.failure(
        &resource,
        echo_core::application::object_store::maintenance::RepairReason::Missing,
    );
    let deleted_version = f.h.snapshot().head.version + 1;
    let (raced_head, raced_bytes) = raced_normal_head(
        &f.h,
        f.h.writer_id,
        2,
        vec![
            Change::Remove(ObjectKey::resource(resource.digest)),
            Change::Remove(ObjectKey::uuid(Kind::Song, song_id)),
            Change::from(Record::Tombstone {
                target: Kind::Song,
                object_id: song_id,
                writer_id: f.h.writer_id,
                deleted_version,
            }),
        ],
    );
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/song.flac")))
        .unwrap();
    let mut head_puts = 0u32;
    f.h.server.intercept(move |request| {
        if request.method == "PUT" && request.key == "head.json" {
            head_puts += 1;
            if head_puts == 1 {
                return crate::harness::server::Action::RaceKey(
                    "head.json".into(),
                    raced_bytes.clone(),
                );
            }
        }
        crate::harness::server::Action::Pass
    });
    f.h.server.reset_log();
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(
        outcome.status,
        RepairStatus::Stopped(RepairStop::NotIndexed)
    );
    assert_eq!(f.h.snapshot().head, raced_head);
    assert!(f
        .h
        .server
        .requests()
        .iter()
        .all(|request| request.method == "GET"
            || (request.method == "PUT" && request.key == "head.json")));
    assert!(f.h.server.get(&old_key).is_none());
    no_deletes(&f.h);
}

#[test]
fn repair_and_cleanup_are_mutually_exclusive() {
    let mut f = Fixture::new();
    let bytes = b"exclusive-audio-1";
    let (resource, _) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    let options = Harness::options(NOW);
    let preview = f.h.preview(&options).unwrap();
    assert!(preview.complete);
    f.h.server.remove(&old_key);
    f.originals.write("media/song.flac", bytes);
    let failure = f.h.failure(
        &resource,
        echo_core::application::object_store::maintenance::RepairReason::Missing,
    );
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
    let session = assert_paused(&outcome, RepairPause::PermissionDenied).clone();
    f.h.server.reset_log();
    let cleanup =
        f.h.confirm(&options, &preview, &CleanupSelection::AllReclaimable);
    assert!(matches!(cleanup, Err(MaintenanceError::RecoveryRequired)));
    assert!(f.h.server.delete_requests().is_empty());

    f.h.server
        .intercept(|_| crate::harness::server::Action::Pass);
    let resumed = f
        .repair()
        .resume(&session, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert!(matches!(
        resumed.status,
        RepairStatus::Repaired { created: false }
    ));
    let repaired = resumed.resource.unwrap();

    let current = f.h.snapshot();
    let _cleanup_lock = acquire_lock(
        &f.h.writer,
        &current,
        Uuid::new_v4(),
        MaintenancePurpose::Cleanup,
    )
    .unwrap();
    let locked = f.h.snapshot();
    f.h.server.reset_log();
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(
        inspection.action,
        echo_core::application::object_store::maintenance::RepairAction::Stop(
            RepairStop::MaintenanceActive
        )
    );
    let blocked = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(
        blocked.status,
        RepairStatus::Stopped(RepairStop::MaintenanceActive)
    );
    assert_eq!(f.h.snapshot(), locked);
    assert!(f
        .h
        .server
        .requests()
        .iter()
        .all(|request| request.method == "GET"));
    no_deletes(&f.h);
    recover_latest(&f.h.writer).unwrap();
    assert_eq!(f.h.snapshot().head.mode, Mode::Normal);
    assert_ne!(
        f.h.snapshot().head.resource_space_id,
        repaired.resource_space_id
    );
}
