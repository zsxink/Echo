//! Targeted exclusive repair tests through the real signed S3 adapter against
//! the loopback peer. Every repair uses the writer credential, which cannot
//! delete originals, and every scenario asserts that no DELETE is sent.
use super::harness::{repair_source, FsOriginals, Harness};
use echo_core::application::object_store::maintenance::{
    ReferenceState, RemoteObjectState, RepairAction, RepairFailure, RepairPending, RepairReason,
    RepairStop, SourceState,
};
use echo_core::application::object_store::Change;
use echo_core::application::ports::object_store::ContentStore;
use echo_core::domain::object_store::{
    blob_key, Digest, ObjectKey, Record, Resource, ResourceKind,
};
use echo_core::LibraryRootId;
use uuid::Uuid;

pub struct Fixture {
    pub h: Harness,
    pub originals: FsOriginals,
    pub root: LibraryRootId,
}

impl Fixture {
    pub fn new() -> Self {
        Self {
            h: Harness::new(),
            originals: FsOriginals::new(),
            root: LibraryRootId::new(),
        }
    }

    pub fn publish_audio(&mut self, bytes: &[u8], path: &str) -> (Resource, Uuid) {
        let song_id = Uuid::new_v4();
        let space = self.h.space();
        let resource = self.h.upload(bytes, space, vec![song_id]);
        self.h.publish([
            Change::from(Harness::resource_record(resource.clone())),
            Change::from(Harness::song(song_id, resource.digest, path)),
        ]);
        (resource, song_id)
    }

    pub fn repair(&self) -> echo_core::application::object_store::maintenance::Repair<'_> {
        self.h.repair(&self.originals, self.root)
    }
}

pub fn no_deletes(h: &Harness) {
    assert!(
        h.server.delete_requests().is_empty(),
        "repair must never send DELETE: {:?}",
        h.server.delete_requests()
    );
}

fn no_head_or_claim_probe(h: &Harness) {
    let requests = h.server.requests();
    assert!(
        requests.iter().all(|request| request.method != "HEAD"),
        "repair must not issue per-object HEAD probes"
    );
    assert!(
        requests
            .iter()
            .all(|request| !request.key.starts_with("claims/")),
        "exclusive repair must not create or inspect upload claims"
    );
}

#[test]
fn missing_original_is_repaired_in_a_fresh_space_without_deleting_old_key() {
    let mut f = Fixture::new();
    let bytes = b"trusted-audio-bytes";
    let (resource, song_id) = f.publish_audio(bytes, "media/song.flac");
    let other_bytes = b"other-audio-bytes!!";
    let (other, _) = f.publish_audio(other_bytes, "media/other.flac");
    let old_key = resource.key();
    let other_key = other.key();
    f.originals.write("media/song.flac", bytes);
    f.h.server.remove(&old_key);
    let before = f.h.snapshot();
    let failure = f.h.failure(&resource, RepairReason::Missing);

    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(inspection.reference, ReferenceState::Referenced);
    assert_eq!(inspection.remote, RemoteObjectState::Missing);
    assert_eq!(inspection.source, SourceState::Present);
    assert_eq!(inspection.action, RepairAction::Repair);
    assert_eq!(f.h.snapshot().head.version, before.head.version);

    f.h.server.reset_log();
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert!(matches!(
        outcome.status,
        echo_core::application::object_store::maintenance::RepairStatus::Repaired { created: true }
    ));
    f.h.reload().unwrap();
    let exit = outcome.exit.as_ref().expect("repair exits maintenance");
    assert_ne!(exit.resource_space_id, before.head.resource_space_id);
    assert_ne!(exit.resource_space_id, resource.resource_space_id);
    assert_eq!(
        exit.previous_resource_space_id,
        before.head.resource_space_id
    );
    assert_eq!(exit.version, before.head.version + 2);
    assert_eq!(exit.token, f.h.snapshot().token);

    let after = f.h.snapshot();
    assert_eq!(
        after.head.mode,
        echo_core::domain::object_store::Mode::Normal
    );
    assert!(after.head.maintenance.is_none());
    assert_eq!(after.head.resource_space_id, exit.resource_space_id);
    assert_eq!(after.head.receipts, before.head.receipts);
    let repaired = outcome.resource.as_ref().unwrap();
    assert_eq!(repaired.digest, resource.digest);
    assert_eq!(repaired.byte_len, resource.byte_len);
    assert_eq!(repaired.songs, vec![song_id]);
    assert_eq!(repaired.resource_space_id, exit.resource_space_id);
    assert_eq!(
        repaired.key(),
        blob_key(exit.resource_space_id, resource.digest)
    );
    assert_eq!(f.h.read(repaired), bytes);
    assert_eq!(f.h.server.get(&old_key), None, "old key was already absent");
    assert!(
        f.h.server.get(&other_key).is_some(),
        "other originals stay intact"
    );
    assert_eq!(
        f.h.catalog.get(ObjectKey::resource(other.digest)),
        Some(&Record::Resource { resource: other })
    );
    assert_eq!(
        f.h.catalog.get(ObjectKey::resource(resource.digest)),
        Some(&Record::Resource {
            resource: repaired.clone()
        })
    );
    assert_eq!(
        f.h.catalog.get(ObjectKey::uuid(
            echo_core::domain::object_store::Kind::Song,
            song_id
        )),
        Some(&Harness::song(song_id, resource.digest, "media/song.flac"))
    );
    no_deletes(&f.h);
    no_head_or_claim_probe(&f.h);
    // The target key was created conditionally exactly once.
    let target = blob_key(exit.resource_space_id, resource.digest);
    let target_puts: Vec<_> =
        f.h.server
            .requests()
            .into_iter()
            .filter(|request| request.method == "PUT" && request.key == target)
            .collect();
    assert_eq!(target_puts.len(), 1);
    assert_eq!(
        target_puts[0]
            .headers
            .get("if-none-match")
            .map(String::as_str),
        Some("*")
    );
}

#[test]
fn corrupt_original_is_repaired_and_old_bad_key_is_not_deleted() {
    let mut f = Fixture::new();
    let bytes = b"correct-audio-16";
    let (resource, _) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    f.originals.write("media/song.flac", bytes);
    let bad = b"corrupt-audio-16";
    assert_eq!(bad.len(), bytes.len());
    f.h.server.replace(&old_key, bad);
    let failure = f.h.failure(&resource, RepairReason::Corrupt);

    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(inspection.remote, RemoteObjectState::Corrupt);
    assert_eq!(inspection.action, RepairAction::Repair);
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    let repaired = outcome.resource.unwrap();
    assert_eq!(f.h.read(&repaired), bytes);
    assert_eq!(f.h.server.get(&old_key).as_deref(), Some(&bad[..]));
    assert_ne!(repaired.key(), old_key);
    no_deletes(&f.h);
}

#[test]
fn single_404_that_recovers_reuses_existing_without_rewriting() {
    let mut f = Fixture::new();
    let bytes = b"recoverable-audio";
    let (resource, _) = f.publish_audio(bytes, "media/song.flac");
    let key = resource.key();
    f.originals.write("media/song.flac", bytes);
    let before = f.h.snapshot();
    let mut calls = 0u32;
    f.h.server.intercept(move |request| {
        if request.method == "GET" && request.key == key {
            calls += 1;
            if calls == 1 {
                return crate::harness::server::Action::Status(404);
            }
        }
        crate::harness::server::Action::Pass
    });
    f.h.server.reset_log();
    let failure = f.h.failure(&resource, RepairReason::Missing);
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(inspection.remote, RemoteObjectState::Present);
    assert_eq!(inspection.action, RepairAction::ReuseExisting);
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(
        outcome.status,
        echo_core::application::object_store::maintenance::RepairStatus::ReusedExisting
    );
    assert_eq!(f.h.snapshot(), before);
    assert!(outcome.exit.is_none());
    assert!(f
        .h
        .server
        .requests()
        .iter()
        .all(|request| request.method == "GET"));
    no_deletes(&f.h);
}

#[test]
fn network_failure_and_permission_denial_never_authorize_repair() {
    for (status, expected) in [
        (503, RepairPending::RemoteUnavailable),
        (403, RepairPending::PermissionDenied),
    ] {
        let mut f = Fixture::new();
        let bytes = b"unreachable-audio";
        let (resource, _) = f.publish_audio(bytes, "media/song.flac");
        let key = resource.key();
        let hook_key = key.clone();
        f.originals.write("media/song.flac", bytes);
        f.h.server.intercept(move |request| {
            if request.method == "GET" && request.key == hook_key {
                crate::harness::server::Action::Status(status)
            } else {
                crate::harness::server::Action::Pass
            }
        });
        let before = f.h.snapshot();
        f.h.server.reset_log();
        let failure = f.h.failure(&resource, RepairReason::Missing);
        let inspection = f
            .repair()
            .inspect(&failure, Some(&repair_source("media/song.flac")))
            .unwrap();
        assert_eq!(inspection.action, RepairAction::Pending(expected));
        let outcome = f
            .repair()
            .confirm(&inspection, Some(&repair_source("media/song.flac")))
            .unwrap();
        assert_eq!(
            outcome.status,
            echo_core::application::object_store::maintenance::RepairStatus::Pending(expected)
        );
        assert_eq!(f.h.snapshot(), before);
        assert!(f.h.server.get(&key).is_some());
        no_deletes(&f.h);
    }
}

#[test]
fn missing_or_mismatched_local_source_keeps_pending_without_lock_or_upload() {
    for (write, expected) in [
        (false, RepairPending::NoTrustedSource),
        (true, RepairPending::SourceMismatch),
    ] {
        let mut f = Fixture::new();
        let bytes = b"trusted-source-audio";
        let (resource, _) = f.publish_audio(bytes, "media/song.flac");
        let old_key = resource.key();
        f.h.server.remove(&old_key);
        if write {
            f.originals
                .write("media/song.flac", b"different-audio-bytes");
        }
        let before = f.h.snapshot();
        f.h.server.reset_log();
        let failure = f.h.failure(&resource, RepairReason::Missing);
        let inspection = f
            .repair()
            .inspect(&failure, Some(&repair_source("media/song.flac")))
            .unwrap();
        assert_eq!(inspection.action, RepairAction::Pending(expected));
        let outcome = f
            .repair()
            .confirm(&inspection, Some(&repair_source("media/song.flac")))
            .unwrap();
        assert_eq!(
            outcome.status,
            echo_core::application::object_store::maintenance::RepairStatus::Pending(expected)
        );
        assert_eq!(f.h.snapshot(), before);
        assert_eq!(f.h.server.get(&old_key), None);
        assert!(f
            .h
            .server
            .requests()
            .iter()
            .all(|request| request.method == "GET"));
        no_deletes(&f.h);
    }
}

#[test]
fn version_unknown_and_generation_change_stop_without_any_write() {
    let mut f = Fixture::new();
    let bytes = b"stale-context-audio";
    let (resource, _) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    f.h.server.remove(&old_key);
    f.originals.write("media/song.flac", bytes);
    let before = f.h.snapshot();
    let mut future = f.h.failure(&resource, RepairReason::Missing);
    future.root_version += 1;
    let inspection = f
        .repair()
        .inspect(&future, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(
        inspection.action,
        RepairAction::Pending(RepairPending::VersionUnknown)
    );
    assert!(matches!(
        f.repair()
            .confirm(&inspection, Some(&repair_source("media/song.flac")))
            .unwrap()
            .status,
        echo_core::application::object_store::maintenance::RepairStatus::Pending(
            RepairPending::VersionUnknown
        )
    ));
    assert_eq!(f.h.snapshot(), before);

    let mut other_generation = f.h.failure(&resource, RepairReason::Missing);
    other_generation.generation += 1;
    let inspection = f
        .repair()
        .inspect(&other_generation, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(
        inspection.action,
        RepairAction::Stop(RepairStop::GenerationChanged)
    );
    assert!(matches!(
        f.repair()
            .confirm(&inspection, Some(&repair_source("media/song.flac")))
            .unwrap()
            .status,
        echo_core::application::object_store::maintenance::RepairStatus::Stopped(
            RepairStop::GenerationChanged
        )
    ));
    assert_eq!(f.h.snapshot(), before);
    no_deletes(&f.h);
}

#[test]
fn revoked_reference_stops_and_unindexed_orphan_is_never_registered() {
    let mut f = Fixture::new();
    let bytes = b"revoked-audio-16";
    let (resource, song_id) = f.publish_audio(bytes, "media/song.flac");
    let old_key = resource.key();
    f.originals.write("media/song.flac", bytes);
    let failure = f.h.failure(&resource, RepairReason::Missing);
    f.h.server.remove(&old_key);
    let deleted_version = f.h.snapshot().head.version + 1;
    f.h.publish([
        Change::Remove(ObjectKey::resource(resource.digest)),
        Change::Remove(ObjectKey::uuid(
            echo_core::domain::object_store::Kind::Song,
            song_id,
        )),
        Change::from(Record::Tombstone {
            target: echo_core::domain::object_store::Kind::Song,
            object_id: song_id,
            writer_id: f.h.writer_id,
            deleted_version,
        }),
    ]);
    let before = f.h.snapshot();
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(
        inspection.action,
        RepairAction::Stop(RepairStop::NotIndexed)
    );
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(
        outcome.status,
        echo_core::application::object_store::maintenance::RepairStatus::Stopped(
            RepairStop::NotIndexed
        )
    );
    assert_eq!(f.h.snapshot(), before);
    assert!(f.h.server.get(&old_key).is_none());
    assert!(f
        .h
        .catalog
        .get(ObjectKey::resource(resource.digest))
        .is_none());

    // A same-key bad object that was never indexed has no switchable reference.
    let space = f.h.space();
    let orphan_digest = Digest::of(b"orphan-bad-audio");
    let orphan_key = blob_key(space, orphan_digest);
    f.h.server.seed(&orphan_key, b"orphan-bad-audio");
    let orphan = RepairFailure::for_resource(
        f.h.library_id,
        before.head.generation,
        before.head.version,
        &Resource {
            digest: orphan_digest,
            byte_len: 16,
            resource_space_id: space,
            kind: ResourceKind::Audio,
            mime: "audio/flac".into(),
            songs: vec![Uuid::new_v4()],
        },
        RepairReason::Corrupt,
    )
    .unwrap();
    let inspection = f
        .repair()
        .inspect(&orphan, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(
        inspection.action,
        RepairAction::Stop(RepairStop::NotIndexed)
    );
    let outcome = f
        .repair()
        .confirm(&inspection, Some(&repair_source("media/song.flac")))
        .unwrap();
    assert_eq!(
        outcome.status,
        echo_core::application::object_store::maintenance::RepairStatus::Stopped(
            RepairStop::NotIndexed
        )
    );
    assert_eq!(f.h.snapshot(), before);
    assert_eq!(
        f.h.server.get(&orphan_key).as_deref(),
        Some(&b"orphan-bad-audio"[..])
    );
    assert!(f
        .h
        .catalog
        .get(ObjectKey::resource(orphan_digest))
        .is_none());
    no_deletes(&f.h);
}

#[test]
fn unreferenced_image_resource_reports_revoked_reference() {
    let mut f = Fixture::new();
    let bytes = b"unused-image-bytes";
    let space = f.h.space();
    let image = Resource {
        digest: Digest::of(bytes),
        byte_len: bytes.len() as u64,
        resource_space_id: space,
        kind: ResourceKind::Image,
        mime: "image/png".into(),
        songs: vec![],
    };
    let mut reader = &bytes[..];
    f.h.writer.create(&image, &mut reader).unwrap();
    f.h.publish([Change::from(Record::Resource {
        resource: image.clone(),
    })]);
    let failure = f.h.failure(&image, RepairReason::Missing);
    f.h.server.remove(&image.key());
    f.originals.write("media/cover.png", bytes);
    let inspection = f
        .repair()
        .inspect(&failure, Some(&repair_source("media/cover.png")))
        .unwrap();
    assert_eq!(inspection.reference, ReferenceState::Revoked);
    assert_eq!(
        inspection.action,
        RepairAction::Stop(RepairStop::ReferenceRevoked)
    );
    no_deletes(&f.h);
}
