//! OS-08 read-only space inventory: object enumeration, claim/page/orphan
//! classification, protection and preflight failure reporting.
#![allow(clippy::too_many_lines)]

#[path = "support/object_store.rs"]
mod memory;
#[path = "support/object_store_maintenance.rs"]
mod support;

use echo_core::application::object_store::maintenance::{
    Cleanup, CleanupOptions, ProtectionInput, SpacePreview,
};
use echo_core::domain::object_store::claims::new_claim;
use echo_core::domain::object_store::maintenance::{
    ClaimUsage, OrphanKind, ProtectionReason, VersioningState,
};
use echo_core::domain::object_store::{
    claim_key, ClaimState, DataPage, Digest, Document, Kind, Record, Resource, ResourceKind,
};
use support::{fresh_store, publish, version_listing, FakeMaintenance};
use uuid::Uuid;

fn playlist(id: u128, name: &str) -> Record {
    Record::Playlist {
        playlist_id: Uuid::from_u128(id),
        name: name.into(),
        created_at: None,
        cover: None,
    }
}

fn resource(space: Uuid, bytes: &[u8]) -> Resource {
    Resource {
        digest: Digest::of(bytes),
        byte_len: bytes.len() as u64,
        resource_space_id: space,
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![Uuid::from_u128(0x50)],
    }
}

fn with_resource() -> (memory::MemoryStore, Resource) {
    let (store, catalog) = fresh_store();
    let space = catalog.snapshot().head.resource_space_id;
    let bytes = b"published-audio";
    let resource = resource(space, bytes);
    let song = Record::Song {
        song_id: Uuid::from_u128(0x50),
        audio: resource.digest,
        path: echo_core::RelativeMediaPath::new("song.flac").unwrap(),
        added_at: 1,
        title: None,
        artist: None,
        album: None,
        lyrics: None,
        cover: None,
    };
    store
        .0
        .lock()
        .unwrap()
        .objects
        .insert(resource.key(), bytes.to_vec());
    let _ = publish(
        &store,
        vec![
            song,
            Record::Resource {
                resource: resource.clone(),
            },
        ],
    );
    (store, resource)
}

fn preview(store: &memory::MemoryStore, options: &CleanupOptions) -> SpacePreview {
    let fake = FakeMaintenance::new(store);
    Cleanup {
        version: store,
        store: &fake,
        options,
    }
    .preview()
    .unwrap()
}

fn failure(preview: &SpacePreview) -> String {
    preview
        .failure
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default()
}

#[test]
fn clean_preview_reports_effective_and_physical_bytes() {
    let (store, resource) = with_resource();
    let options = CleanupOptions::new(1_000);
    let preview = preview(&store, &options);
    assert!(preview.complete, "{:?}", preview.failure);
    assert!(preview.failure.is_none());
    assert!(preview.effective.objects > 0);
    assert!(preview.effective.bytes >= resource.byte_len);
    assert!(preview.candidates.is_empty());
    assert_eq!(preview.physical.versioning, VersioningState::Disabled);
    assert_eq!(
        preview.physical.visible_logical_bytes,
        Some(preview.effective.bytes)
    );
    assert_eq!(
        preview.physical.total_physical_bytes,
        preview.physical.visible_logical_bytes
    );
    assert_eq!(preview.logical_release(), preview.reclaimable);
}

#[test]
fn orphan_kinds_are_candidates_and_costs_are_counted() {
    let (store, _resource) = with_resource();
    let space = store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .resource_space_id;
    let fake = FakeMaintenance::new(&store);
    let old = fake.put(&support::blob_key(space, b"old"), b"old", Some(100));
    let page = DataPage {
        format_version: 1,
        kind: Kind::Playlist,
        slot: Digest::of(Uuid::from_u128(1).as_bytes()).slot(),
        records: vec![playlist(1, "old page")],
    };
    let page_bytes = page.encode().unwrap();
    let page_key = format!("pages/{}/{}", Uuid::new_v4(), Uuid::new_v4());
    let _ = fake.put(&page_key, &page_bytes, Some(100));
    let _ = fake.put("probe/one", b"probe", Some(100));
    let options = CleanupOptions::new(1_000);
    let preview = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    }
    .preview()
    .unwrap();
    assert!(preview.complete, "{:?}", preview.failure);
    let kinds: Vec<_> = preview.orphans.iter().map(|orphan| orphan.kind).collect();
    assert!(kinds.contains(&OrphanKind::OldOriginal));
    assert!(kinds.contains(&OrphanKind::HistoricalPage));
    assert!(kinds.contains(&OrphanKind::Probe));
    assert_eq!(preview.costs.old_originals.bytes, old.byte_len);
    assert_eq!(
        preview.costs.historical_pages.bytes,
        page_bytes.len() as u64
    );
    assert_eq!(preview.costs.probes.bytes, 5);
    assert!(preview
        .candidates
        .iter()
        .any(|candidate| candidate.key == old.key));
    assert!(preview
        .candidates
        .iter()
        .any(|candidate| candidate.key == page_key));
    assert!(preview
        .candidates
        .iter()
        .any(|candidate| candidate.key == "probe/one"));
}

#[test]
fn grace_unknown_age_active_upload_and_pending_are_protected() {
    let (store, _resource) = with_resource();
    let space = store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .resource_space_id;
    let fake = FakeMaintenance::new(&store);
    let grace = fake.put(&support::blob_key(space, b"grace"), b"grace", Some(995));
    let unknown = fake.put(&support::blob_key(space, b"unknown"), b"unknown", None);
    let active = fake.put(&support::blob_key(space, b"active"), b"active", Some(100));
    fake.set_uploads(vec![
        echo_core::application::ports::object_store::maintenance::MultipartUpload {
            key: active.key,
            upload_id: "upload-1".into(),
            initiated_epoch_secs: Some(1),
        },
    ]);
    let options = CleanupOptions::new(1_000)
        .with_grace(10)
        .with_protection(ProtectionInput::complete().protect("pending/key"));
    let preview = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    }
    .preview()
    .unwrap();
    let reasons: Vec<_> = preview
        .orphans
        .iter()
        .filter_map(|orphan| orphan.protection)
        .collect();
    assert!(reasons.contains(&ProtectionReason::GracePeriod));
    assert!(reasons.contains(&ProtectionReason::UnknownAge));
    assert!(reasons.contains(&ProtectionReason::ActiveUpload));
    assert!(!preview
        .candidates
        .iter()
        .any(|candidate| candidate.key == grace.key));
    assert!(preview
        .orphans
        .iter()
        .any(|orphan| orphan.key == unknown.key
            && orphan.protection == Some(ProtectionReason::UnknownAge)));
    assert_eq!(preview.costs.incomplete_multipart.uploads, Some(1));
    assert!(preview
        .limitations
        .iter()
        .any(|line| line.contains("multipart")));
}

#[test]
fn held_claim_is_protected_and_expired_or_completed_claims_are_costed() {
    let (store, resource) = with_resource();
    let space = store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .resource_space_id;
    let library = store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .library_id;
    let fake = FakeMaintenance::new(&store);
    let held = new_claim(
        library,
        space,
        Digest::of(b"held-claim"),
        5,
        Uuid::from_u128(11),
        Uuid::from_u128(12),
        90,
    )
    .unwrap();
    let held_bytes = held.encode().unwrap();
    fake.put(&claim_key(space, held.digest), &held_bytes, Some(1_000));
    let expired = new_claim(
        library,
        space,
        Digest::of(b"expired-claim"),
        5,
        Uuid::from_u128(11),
        Uuid::from_u128(12),
        90,
    )
    .unwrap();
    fake.put(
        &claim_key(space, expired.digest),
        &expired.encode().unwrap(),
        Some(100),
    );
    let options = CleanupOptions::new(1_000);
    let preview = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    }
    .preview()
    .unwrap();
    assert_eq!(preview.costs.claims.held, 2);
    assert!(preview
        .orphans
        .iter()
        .any(|orphan| orphan.key.contains(&held.digest.to_string())
            && orphan.protection == Some(ProtectionReason::Claim)));
    assert!(preview
        .candidates
        .iter()
        .any(|candidate| candidate.key.contains(&expired.digest.to_string())));
    assert_eq!(preview.costs.claims.total(), 2);
    assert_eq!(
        preview.costs.claims.bytes,
        held_bytes.len() as u64 + expired.encode().unwrap().len() as u64
    );
    let _ = resource;
}

#[test]
fn incomplete_protection_turns_reclaimable_space_into_unknown() {
    let (store, _resource) = with_resource();
    let space = store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .resource_space_id;
    let fake = FakeMaintenance::new(&store);
    fake.put(&support::blob_key(space, b"orphan"), b"orphan", Some(100));
    let options = CleanupOptions::new(1_000).with_protection(ProtectionInput::incomplete());
    let preview = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    }
    .preview()
    .unwrap();
    assert!(!preview.complete);
    assert_eq!(
        preview.failure,
        Some(echo_core::domain::object_store::maintenance::PreflightFailure::ProtectionIncomplete)
    );
    assert!(preview.candidates.is_empty());
    assert!(preview.unknown.bytes > 0);
    assert!(preview
        .orphans
        .iter()
        .any(|orphan| orphan.protection.is_none()
            && orphan.category
                == echo_core::domain::object_store::maintenance::SpaceCategory::Unknown));
}

#[test]
fn unknown_keys_are_reported_not_reclaimed() {
    let (store, _resource) = with_resource();
    let fake = FakeMaintenance::new(&store);
    fake.put("mystery/object", b"mystery", Some(100));
    let options = CleanupOptions::new(1_000);
    let preview = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    }
    .preview()
    .unwrap();
    assert!(preview.complete);
    assert_eq!(preview.unknown_keys.len(), 1);
    assert_eq!(preview.unknown_keys[0].key, "mystery/object");
    assert!(preview.unknown.bytes >= 7);
}

#[test]
fn version_history_and_version_errors_become_physical_limitations() {
    let (store, _resource) = with_resource();
    let fake = FakeMaintenance::new(&store);
    fake.state.lock().unwrap().versions = version_listing(true);
    let options = CleanupOptions::new(1_000);
    let preview = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    }
    .preview()
    .unwrap();
    assert_eq!(preview.physical.versioning, VersioningState::Enabled);
    assert_eq!(preview.physical.historical_version_bytes, Some(7));
    assert_eq!(preview.physical.total_physical_bytes, None);

    let (store, _resource) = with_resource();
    let fake = FakeMaintenance::new(&store);
    fake.fail_versions(echo_core::application::ports::object_store::StoreError::Denied);
    let preview = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    }
    .preview()
    .unwrap();
    assert_eq!(preview.physical.versioning, VersioningState::Unknown);
    assert!(preview
        .limitations
        .iter()
        .any(|line| line.contains("versioning")));
}

#[test]
fn enumeration_and_object_errors_are_reported_without_candidates() {
    let scenarios: [fn(&memory::MemoryStore, &FakeMaintenance<'_>); 4] = [
        |_store, fake| {
            fake.fail_list(echo_core::application::ports::object_store::StoreError::Unavailable);
        },
        |_store, fake| {
            fake.fail_uploads(echo_core::application::ports::object_store::StoreError::Denied);
        },
        |_store, fake| fake.hide("head.json"),
        |_store, fake| {
            fake.put_object(
                echo_core::application::ports::object_store::maintenance::RemoteObject {
                    key: "head.json".into(),
                    byte_len: 1,
                    token: "wrong-token".into(),
                    modified_epoch_secs: Some(100),
                },
            );
        },
    ];
    for mutate in scenarios {
        let (store, _resource) = with_resource();
        let fake = FakeMaintenance::new(&store);
        mutate(&store, &fake);
        let options = CleanupOptions::new(1_000);
        let preview = Cleanup {
            version: &store,
            store: &fake,
            options: &options,
        }
        .preview()
        .unwrap();
        assert!(
            !preview.complete,
            "failure expected for {}",
            failure(&preview)
        );
        assert!(preview.candidates.is_empty());
    }
}

#[test]
fn corrupt_catalog_page_and_missing_resource_fail_preflight() {
    let (store, _resource) = with_resource();
    let page_key = store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .indexes
        .first()
        .unwrap()
        .page
        .key
        .clone();
    let fake = FakeMaintenance::new(&store);
    fake.put(&page_key, b"not a page", Some(100));
    let options = CleanupOptions::new(1_000);
    let preview = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    }
    .preview()
    .unwrap();
    assert!(!preview.complete);

    let (store, resource) = with_resource();
    let fake = FakeMaintenance::new(&store);
    fake.hide(&resource.key());
    let preview = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    }
    .preview()
    .unwrap();
    assert!(failure(&preview).contains("referenced object is missing"));
}

#[test]
fn malformed_claim_records_fail_preflight() {
    let (store, _resource) = with_resource();
    let space = store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .resource_space_id;
    let digest = Digest::of(b"malformed");
    let key = claim_key(space, digest);
    let fake = FakeMaintenance::new(&store);
    fake.put(&key, b"not json", Some(100));
    let options = CleanupOptions::new(1_000);
    let preview = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    }
    .preview()
    .unwrap();
    assert!(failure(&preview).contains("invalid protocol object"));
    let _ = (ClaimState::Abandoned {}, ClaimUsage::default());
}

#[test]
fn malformed_enumerations_and_disappearing_claims_or_history_block_all_candidates() {
    use echo_core::application::ports::object_store::{maintenance::MultipartUpload, StoreError};
    let (store, resource) = with_resource();
    let options = CleanupOptions::new(1_000);
    for scenario in 0..13 {
        let fake = FakeMaintenance::new(&store);
        let old_page = format!("pages/{}/{}", Uuid::new_v4(), Uuid::new_v4());
        let key = if scenario % 2 == 0 {
            claim_key(resource.resource_space_id, resource.digest)
        } else {
            old_page
        };
        match scenario {
            0 => {
                fake.put("", b"bad", Some(100));
            }
            1 => {
                fake.put("head.json", b"stale", Some(100));
            }
            2 | 3 => {
                fake.put(&key, b"bad", Some(100));
                fake.fail_read(&key, StoreError::Denied);
            }
            4 | 5 => {
                fake.put(&key, b"bad", Some(100));
                fake.fail_read(&key, StoreError::Missing);
            }
            6 | 7 => {
                let mut obj = fake.put(&key, b"bad", Some(100));
                obj.byte_len += 1;
                fake.put_object(obj);
            }
            8 => {
                let claim = new_claim(
                    Uuid::new_v4(),
                    resource.resource_space_id,
                    resource.digest,
                    resource.byte_len,
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                    60,
                )
                .unwrap();
                fake.put(&key, &claim.encode().unwrap(), Some(100));
            }
            9 => {
                fake.put(&key, b"corrupt page", Some(100));
            }
            10 => fake.fail_head(&resource.key(), StoreError::Missing),
            11 => fake.fail_head(&resource.key(), StoreError::Denied),
            _ => fake.set_uploads(vec![MultipartUpload {
                key: String::new(),
                upload_id: "bad".into(),
                initiated_epoch_secs: None,
            }]),
        }
        fake.put("probe/existing", b"orphan", Some(1));
        let preview = Cleanup {
            version: &store,
            store: &fake,
            options: &options,
        }
        .preview()
        .unwrap();
        assert!(!preview.complete, "scenario {scenario}");
        assert!(preview.failure.is_some());
        assert!(preview.candidates.is_empty());
    }
}

#[test]
fn completed_and_abandoned_claims_obey_grace_and_local_protection() {
    use echo_core::domain::object_store::claims::{abandon_claim, complete_claim};
    let (store, catalog) = fresh_store();
    let head = &catalog.snapshot().head;
    let fake = FakeMaintenance::new(&store);
    let mut protection = ProtectionInput::complete();
    for i in 0..5 {
        let claim = new_claim(
            head.library_id,
            head.resource_space_id,
            Digest::of(&[i]),
            1,
            Uuid::new_v4(),
            Uuid::new_v4(),
            60,
        )
        .unwrap();
        let claim = match i {
            0 => claim,
            1 | 2 => complete_claim(&claim, "done".into()).unwrap(),
            _ => abandon_claim(&claim).unwrap(),
        };
        let key = claim_key(head.resource_space_id, claim.digest);
        if i == 1 {
            protection = protection.protect(&key);
        }
        let modified = match i {
            0 | 2 => None,
            3 => Some(998),
            _ => Some(10),
        };
        fake.put(&key, &claim.encode().unwrap(), modified);
    }
    let options = CleanupOptions::new(1_000)
        .with_grace(10)
        .with_protection(protection);
    let preview = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    }
    .preview()
    .unwrap();
    assert!(preview.complete);
    assert_eq!(preview.costs.claims.complete, 2);
    assert_eq!(preview.costs.claims.abandoned, 2);
    assert_eq!(preview.candidates.len(), 1);
    for reason in [
        ProtectionReason::Claim,
        ProtectionReason::GracePeriod,
        ProtectionReason::UnknownAge,
        ProtectionReason::PendingOrConflict,
    ] {
        assert!(preview
            .orphans
            .iter()
            .any(|item| item.protection == Some(reason)));
    }
}

#[path = "support/object_store_maintenance_capacity.rs"]
mod capacity;
