use crate::harness::server::BASE_EPOCH;
use crate::harness::{Harness, NOW};
use echo_core::application::object_store::maintenance::{
    CleanupOptions, LocalUsage, OrphanKind, ProtectionInput, ProtectionReason, SpaceAmount,
    SpaceCategory, VersioningState,
};
use echo_core::application::object_store::Change;
use echo_core::domain::object_store::{blob_key, ClaimState, Digest, ObjectKey};
use std::collections::BTreeSet;

struct Fixture {
    h: Harness,
    old_blob: String,
    active_blob: String,
    old_probe: String,
    recent_probe: String,
    protected_probe: String,
    unknown_key: String,
    held_key: String,
    expired_held_key: String,
    complete_key: String,
    abandoned_key: String,
    options: CleanupOptions,
}

#[allow(clippy::too_many_lines)] // Complete preview fixture.
fn fixture() -> Fixture {
    let mut h = Harness::new();
    let space = h.space();
    let song_a = uuid::Uuid::new_v4();
    let song_b = uuid::Uuid::new_v4();
    let old = h.upload(b"old-audio", space, vec![song_a]);
    let keep = h.upload(b"keep-audio", space, vec![song_b]);
    h.publish([
        Change::from(Harness::resource_record(old.clone())),
        Change::from(Harness::resource_record(keep.clone())),
        Change::from(Harness::song(song_a, old.digest, "media/a.flac")),
        Change::from(Harness::song(song_b, keep.digest, "media/b.flac")),
    ]);
    let replacement = h.upload(b"new-audio", space, vec![song_a]);
    h.publish([
        Change::Remove(ObjectKey::resource(old.digest)),
        Change::from(Harness::resource_record(replacement.clone())),
        Change::from(Harness::song(song_a, replacement.digest, "media/a.flac")),
    ]);

    let old_blob = old.key();
    let unknown_key = "notes/keep.txt".to_owned();
    h.server.seed(&unknown_key, b"unknown-bytes");
    let old_probe = "probe/old".to_owned();
    h.server.seed_at(&old_probe, b"old-probe", BASE_EPOCH);
    let recent_probe = "probe/recent".to_owned();
    h.server.seed_at(&recent_probe, b"recent-probe", NOW - 10);
    let protected_probe = "probe/protected".to_owned();
    h.server
        .seed_at(&protected_probe, b"protected-probe", BASE_EPOCH);

    let active_digest = Digest::of(b"active-upload");
    let active_blob = blob_key(space, active_digest);
    h.server.seed_at(&active_blob, b"active-upload", BASE_EPOCH);
    h.server
        .seed_upload(&active_blob, "upload-active", BASE_EPOCH);

    let (held_key, _) = h.claim(
        space,
        Digest::of(b"held-claim"),
        11,
        ClaimState::Held { ttl_seconds: 3600 },
        NOW - 100,
    );
    let (expired_held_key, _) = h.claim(
        space,
        Digest::of(b"expired-claim"),
        12,
        ClaimState::Held { ttl_seconds: 3600 },
        BASE_EPOCH,
    );
    let complete_digest = Digest::of(b"complete-claim");
    let (complete_key, _) = h.claim(
        space,
        complete_digest,
        13,
        ClaimState::Complete {
            key: blob_key(space, complete_digest),
            etag: "\"complete-etag\"".into(),
        },
        BASE_EPOCH,
    );
    let (abandoned_key, _) = h.claim(
        space,
        Digest::of(b"abandoned-claim"),
        14,
        ClaimState::Abandoned {},
        BASE_EPOCH,
    );

    let local = LocalUsage {
        effective: SpaceAmount {
            objects: 1,
            bytes: 2,
        },
        protected: SpaceAmount {
            objects: 3,
            bytes: 4,
        },
        reclaimable: SpaceAmount {
            objects: 5,
            bytes: 6,
        },
        unknown: SpaceAmount {
            objects: 7,
            bytes: 8,
        },
        trash: SpaceAmount {
            objects: 9,
            bytes: 10,
        },
        pending_conflicts: 2,
        complete: true,
    };
    let options = CleanupOptions::new(NOW)
        .with_grace(100)
        .with_protection(ProtectionInput::complete().protect(protected_probe.clone()))
        .with_local(local);
    Fixture {
        h,
        old_blob,
        active_blob,
        old_probe,
        recent_probe,
        protected_probe,
        unknown_key,
        held_key,
        expired_held_key,
        complete_key,
        abandoned_key,
        options,
    }
}

fn orphan<'a>(
    preview: &'a echo_core::application::object_store::maintenance::SpacePreview,
    key: &str,
) -> &'a echo_core::application::object_store::maintenance::Orphan {
    preview
        .orphans
        .iter()
        .find(|orphan| orphan.key == key)
        .unwrap_or_else(|| panic!("missing orphan {key}"))
}

#[test]
#[allow(clippy::too_many_lines)] // One preview with every category and cost.
fn preview_classifies_effective_protected_reclaimable_and_unknown_usage() {
    let fixture = fixture();
    let preview = fixture.h.preview(&fixture.options).unwrap();
    assert!(
        preview.complete,
        "unexpected failure: {:?}",
        preview.failure
    );
    assert_eq!(preview.failure, None);
    assert_eq!(preview.root.version, fixture.h.head.version);
    assert_eq!(preview.root.token, fixture.h.snapshot().token);
    assert!(preview.local.is_some());
    assert_eq!(preview.local.unwrap().pending_conflicts, 2);
    assert_eq!(preview.local.unwrap().trash.bytes, 10);
    assert_eq!(preview.logical_release(), preview.reclaimable);

    assert!(preview.effective.objects > 0);
    assert!(preview.effective.bytes > 9 + 10);

    let held = orphan(&preview, &fixture.held_key);
    assert_eq!(held.category, SpaceCategory::Protected);
    assert_eq!(held.protection, Some(ProtectionReason::Claim));
    let active = orphan(&preview, &fixture.active_blob);
    assert_eq!(active.category, SpaceCategory::Protected);
    assert_eq!(active.protection, Some(ProtectionReason::ActiveUpload));
    let recent = orphan(&preview, &fixture.recent_probe);
    assert_eq!(recent.category, SpaceCategory::Protected);
    assert_eq!(recent.protection, Some(ProtectionReason::GracePeriod));
    let protected = orphan(&preview, &fixture.protected_probe);
    assert_eq!(protected.category, SpaceCategory::Protected);
    assert_eq!(
        protected.protection,
        Some(ProtectionReason::PendingOrConflict)
    );

    let candidate_keys: BTreeSet<_> = preview
        .candidates
        .iter()
        .map(|candidate| candidate.key.as_str())
        .collect();
    for key in [
        fixture.old_blob.as_str(),
        fixture.old_probe.as_str(),
        fixture.expired_held_key.as_str(),
        fixture.complete_key.as_str(),
        fixture.abandoned_key.as_str(),
    ] {
        assert!(candidate_keys.contains(key), "missing candidate {key}");
        assert_eq!(orphan(&preview, key).category, SpaceCategory::Reclaimable);
    }
    let historical_pages: Vec<_> = preview
        .candidates
        .iter()
        .filter(|candidate| candidate.kind == OrphanKind::HistoricalPage)
        .collect();
    assert!(!historical_pages.is_empty());
    for forbidden in [
        fixture.active_blob.as_str(),
        fixture.held_key.as_str(),
        fixture.recent_probe.as_str(),
        fixture.protected_probe.as_str(),
        fixture.unknown_key.as_str(),
    ] {
        assert!(!candidate_keys.contains(forbidden));
    }
    assert_eq!(preview.unknown_keys.len(), 1);
    assert_eq!(preview.unknown_keys[0].key, fixture.unknown_key);
    assert_eq!(preview.unknown_keys[0].bytes, 13);
    assert_eq!(preview.unknown.bytes, 13);
    assert_eq!(preview.unknown.objects, 1);

    let claims_bytes = [
        &fixture.held_key,
        &fixture.expired_held_key,
        &fixture.complete_key,
        &fixture.abandoned_key,
    ]
    .iter()
    .map(|key| fixture.h.server.get(key).unwrap().len() as u64)
    .sum::<u64>();
    assert_eq!(preview.costs.claims.held, 2);
    assert_eq!(preview.costs.claims.complete, 1);
    assert_eq!(preview.costs.claims.abandoned, 1);
    assert_eq!(preview.costs.claims.bytes, claims_bytes);
    assert_eq!(preview.costs.incomplete_multipart.uploads, Some(1));
    assert_eq!(preview.costs.incomplete_multipart.bytes, None);
    assert!(preview
        .limitations
        .iter()
        .any(|note| note.contains("multipart")));
    let page_bytes: u64 = historical_pages.iter().map(|page| page.byte_len).sum();
    assert_eq!(
        preview.costs.historical_pages.objects,
        historical_pages.len()
    );
    assert_eq!(preview.costs.historical_pages.bytes, page_bytes);
    assert_eq!(preview.costs.old_originals.objects, 2);
    assert_eq!(preview.costs.old_originals.bytes, 9 + 13);
    assert_eq!(preview.costs.probes.objects, 3);
    assert_eq!(preview.costs.probes.bytes, 9 + 12 + 15);
    assert_eq!(
        preview.costs.bucket_versions.state,
        VersioningState::Disabled
    );
    assert_eq!(preview.costs.bucket_versions.entries.unwrap().objects, 0);
    assert_eq!(preview.costs.bucket_versions.history.unwrap().objects, 0);

    let total_visible: u64 = fixture
        .h
        .server
        .keys()
        .iter()
        .map(|key| fixture.h.server.get(key).unwrap().len() as u64)
        .sum();
    assert_eq!(preview.physical.visible_logical_bytes, Some(total_visible));
    assert_eq!(preview.physical.historical_version_bytes, Some(0));
    assert_eq!(preview.physical.incomplete_multipart_bytes, None);
    assert_eq!(preview.physical.total_physical_bytes, None);
    assert_eq!(preview.physical.versioning, VersioningState::Disabled);

    let objects = preview.effective.objects
        + preview.protected.objects
        + preview.reclaimable.objects
        + preview.unknown.objects;
    let bytes = preview.effective.bytes
        + preview.protected.bytes
        + preview.reclaimable.bytes
        + preview.unknown.bytes;
    assert_eq!(objects, fixture.h.server.keys().len());
    assert_eq!(bytes, total_visible);
    assert_eq!(
        preview
            .orphans
            .iter()
            .filter(|orphan| orphan.category == SpaceCategory::Reclaimable)
            .count(),
        preview.candidates.len()
    );
}

#[test]
fn known_physical_usage_is_reported_only_when_all_components_are_measured() {
    let h = Harness::new();
    h.server.seed("probe/old", b"probe-bytes");
    let preview = h.preview(&Harness::options(NOW)).unwrap();
    assert!(preview.complete);
    assert_eq!(preview.physical.versioning, VersioningState::Disabled);
    assert_eq!(preview.physical.historical_version_bytes, Some(0));
    assert_eq!(preview.physical.incomplete_multipart_bytes, Some(0));
    let visible: u64 = h
        .server
        .keys()
        .iter()
        .map(|key| h.server.get(key).unwrap().len() as u64)
        .sum();
    assert_eq!(preview.physical.visible_logical_bytes, Some(visible));
    assert_eq!(preview.physical.total_physical_bytes, Some(visible));
}

#[test]
fn bucket_version_history_is_costed_separately_and_unavailable_versioning_is_unknown() {
    let h = Harness::new();
    h.server.set_versioning(VersioningState::Enabled);
    h.server
        .seed_version("pages/old/v1", "v1", 300, false, false, BASE_EPOCH);
    h.server
        .seed_version("pages/old/v1", "v2", 0, false, true, BASE_EPOCH);
    h.server
        .seed_version("head.json", "v3", 200, true, false, BASE_EPOCH);
    let preview = h.preview(&Harness::options(NOW)).unwrap();
    assert!(preview.complete);
    assert_eq!(preview.physical.versioning, VersioningState::Enabled);
    assert_eq!(
        preview.costs.bucket_versions.state,
        VersioningState::Enabled
    );
    assert_eq!(preview.costs.bucket_versions.entries.unwrap().objects, 3);
    assert_eq!(preview.costs.bucket_versions.entries.unwrap().bytes, 500);
    assert_eq!(preview.costs.bucket_versions.history.unwrap().objects, 2);
    assert_eq!(preview.costs.bucket_versions.history.unwrap().bytes, 300);
    assert_eq!(preview.physical.historical_version_bytes, Some(300));
    assert_eq!(preview.physical.total_physical_bytes, None);

    h.server.intercept(|request| {
        if request.method == "GET" && request.query.contains_key("versioning") {
            crate::harness::server::Action::Status(403)
        } else {
            crate::harness::server::Action::Pass
        }
    });
    let denied = h.preview(&Harness::options(NOW)).unwrap();
    assert!(denied.complete);
    assert_eq!(denied.physical.versioning, VersioningState::Unknown);
    assert_eq!(denied.physical.historical_version_bytes, None);
    assert_eq!(denied.physical.total_physical_bytes, None);
    assert_eq!(denied.costs.bucket_versions.entries, None);
    assert_eq!(denied.costs.bucket_versions.history, None);
    assert!(denied
        .limitations
        .iter()
        .any(|note| note.contains("versioning")));
}

#[test]
fn unknown_keys_are_never_candidates_and_incomplete_protection_moves_reclaimable_to_unknown() {
    let fixture = fixture();
    let mut options = fixture.options.clone();
    options.protection = ProtectionInput::incomplete();
    let preview = fixture.h.preview(&options).unwrap();
    assert!(!preview.complete);
    assert_eq!(
        preview.failure,
        Some(
            echo_core::application::object_store::maintenance::PreflightFailure::ProtectionIncomplete
        )
    );
    assert_eq!(preview.reclaimable, SpaceAmount::default());
    assert!(preview.candidates.is_empty());
    assert!(preview.unknown.bytes >= 13);
    assert_eq!(preview.unknown_keys.len(), 1);
    assert!(preview
        .orphans
        .iter()
        .all(|orphan| orphan.category != SpaceCategory::Reclaimable));
    let before = fixture.h.server.delete_requests().len();
    let error = fixture
        .h
        .confirm(
            &options,
            &preview,
            &echo_core::application::object_store::maintenance::CleanupSelection::AllReclaimable,
        )
        .unwrap_err();
    assert!(matches!(
        error,
        echo_core::application::object_store::maintenance::MaintenanceError::Preflight {
            lock_released: true,
            ..
        }
    ));
    assert_eq!(fixture.h.server.delete_requests().len(), before);
    assert!(fixture.h.server.get(&fixture.old_blob).is_some());
    assert!(fixture.h.server.get(&fixture.old_probe).is_some());
}
