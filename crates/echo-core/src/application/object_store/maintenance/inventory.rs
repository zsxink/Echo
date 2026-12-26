//! Read-only full inventory and delete preflight. Any failure leaves zero
//! delete requests and marks unknown usage; only recognized protocol objects
//! that passed every check become candidates.
use super::types::{CleanupOptions, SpacePreview};
use super::{
    preflight_store, root_summary, CleanupCandidate, MultipartUsage, Orphan, OrphanKind,
    PhysicalUsage, PreflightFailure, ProtectionReason, SpaceAmount, SpaceCategory, SpaceCosts,
    UnknownObject, VersionUsage, VersioningState,
};
use crate::application::object_store::Catalog;
use crate::application::ports::object_store::maintenance::{
    MaintenanceStore, MultipartUpload, RemoteObject, VersionListing,
};
use crate::application::ports::object_store::{Snapshot, StoreError, VersionStore};
use crate::domain::object_store::maintenance::{
    orphan_kind, parse_key, validate_page_payload, within_grace, ProtocolKey,
};
use crate::domain::object_store::{
    Claim, ClaimState, Document, Record, MAX_CLAIM_BYTES, MAX_INDEX_BYTES,
};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

#[allow(clippy::too_many_lines)] // One ordered inventory and preflight pass.
pub fn inspect(
    version: &dyn VersionStore,
    store: &dyn MaintenanceStore,
    snapshot: &Snapshot,
    options: &CleanupOptions,
) -> SpacePreview {
    let root = root_summary(snapshot);
    let unknown_total = Cell::new(SpaceAmount::default());
    let failed = |failure: PreflightFailure| SpacePreview {
        root: root.clone(),
        local: options.local,
        effective: SpaceAmount::default(),
        protected: SpaceAmount::default(),
        reclaimable: SpaceAmount::default(),
        unknown: unknown_total.get(),
        orphans: Vec::new(),
        candidates: Vec::new(),
        unknown_keys: Vec::new(),
        costs: SpaceCosts::default(),
        physical: PhysicalUsage::default(),
        complete: false,
        failure: Some(failure),
        limitations: Vec::new(),
    };
    if let Err(error) = snapshot.head.validate() {
        return failed(PreflightFailure::Protocol(error));
    }
    let listed = match store.list_objects("") {
        Ok(objects) => objects,
        Err(error) => return failed(preflight_store("list_objects", error)),
    };
    let mut objects: BTreeMap<String, RemoteObject> = BTreeMap::new();
    for object in listed {
        if object.key.is_empty() || object.key.len() > 1024 {
            return failed(PreflightFailure::EnumerationIncomplete {
                reason: "listed key is empty or exceeds the protocol bound".into(),
            });
        }
        if objects.insert(object.key.clone(), object).is_some() {
            return failed(PreflightFailure::EnumerationIncomplete {
                reason: "listing returned a duplicate key".into(),
            });
        }
    }
    let mut listed_total = SpaceAmount::default();
    for object in objects.values() {
        listed_total.add(object.byte_len);
    }
    unknown_total.set(listed_total);
    let catalog = match Catalog::read(version, snapshot.clone()) {
        Ok(catalog) => catalog,
        Err(StoreError::Protocol(error)) => return failed(PreflightFailure::Protocol(error)),
        Err(error) => return failed(preflight_store("catalog", error)),
    };
    let Some(head_object) = objects.get("head.json") else {
        return failed(PreflightFailure::MissingObject {
            key: "head.json".into(),
        });
    };
    if head_object.token != snapshot.token {
        return failed(PreflightFailure::EnumerationIncomplete {
            reason: "root changed between head read and object listing".into(),
        });
    }
    let uploads = match store.list_multipart_uploads("") {
        Ok(uploads) => uploads,
        Err(error) => return failed(preflight_store("list_multipart_uploads", error)),
    };
    let active_uploads = match active_uploads(uploads) {
        Ok(uploads) => uploads,
        Err(failure) => return failed(failure),
    };
    let versions = store.list_versions("");
    let mut limitations = Vec::new();
    let version_usage = version_usage(versions, &mut limitations);
    let mut costs = SpaceCosts {
        incomplete_multipart: MultipartUsage {
            uploads: Some(active_uploads.len()),
            bytes: if active_uploads.is_empty() {
                Some(0)
            } else {
                None
            },
        },
        bucket_versions: version_usage,
        ..SpaceCosts::default()
    };
    if !active_uploads.is_empty() {
        limitations.push("incomplete multipart part bytes are not measured".into());
    }

    let mut effective = SpaceAmount::default();
    effective.add(head_object.byte_len);
    let mut referenced_pages = BTreeMap::new();
    for index in &snapshot.head.indexes {
        referenced_pages.insert(index.page.key.clone(), index.page.clone());
        if let Some(parsed) = catalog.index(index.kind) {
            for range in &parsed.ranges {
                referenced_pages.insert(range.page.key.clone(), range.page.clone());
            }
        }
    }
    for (key, reference) in &referenced_pages {
        let Some(object) = objects.get(key) else {
            return failed(PreflightFailure::MissingObject { key: key.clone() });
        };
        if object.byte_len != reference.byte_len as u64 {
            return failed(PreflightFailure::LengthMismatch {
                key: key.clone(),
                declared: reference.byte_len as u64,
                actual: object.byte_len,
            });
        }
        effective.add(object.byte_len);
    }
    let mut referenced_blobs = BTreeSet::new();
    for record in catalog.records() {
        let Record::Resource { resource } = record else {
            continue;
        };
        let key = resource.key();
        if parse_key(&key)
            != (ProtocolKey::Blob {
                space: resource.resource_space_id,
                digest: resource.digest,
            })
        {
            return failed(PreflightFailure::InvalidObject {
                key,
                reason: "resource key does not match its declaration".into(),
            });
        }
        let Some(object) = objects.get(&key) else {
            return failed(PreflightFailure::MissingObject { key });
        };
        if object.byte_len != resource.byte_len {
            return failed(PreflightFailure::LengthMismatch {
                key,
                declared: resource.byte_len,
                actual: object.byte_len,
            });
        }
        let meta = match store.head_object(&key) {
            Ok(meta) => meta,
            Err(StoreError::Missing) => return failed(PreflightFailure::MissingObject { key }),
            Err(error) => return failed(preflight_store("head_object", error)),
        };
        if meta.byte_len != resource.byte_len {
            return failed(PreflightFailure::LengthMismatch {
                key,
                declared: resource.byte_len,
                actual: meta.byte_len,
            });
        }
        referenced_blobs.insert(key);
        effective.add(object.byte_len);
    }

    let mut protected = SpaceAmount::default();
    let mut reclaimable = SpaceAmount::default();
    let mut unknown = SpaceAmount::default();
    let mut orphans = Vec::new();
    let mut candidates = Vec::new();
    let mut unknown_keys = Vec::new();
    let mut claim_keys = BTreeSet::new();
    let active_targets: BTreeSet<&str> = active_uploads.iter().map(|u| u.key.as_str()).collect();
    for object in objects.values() {
        let ProtocolKey::Claim { space, digest } = parse_key(&object.key) else {
            continue;
        };
        let bytes = match store.read_object(&object.key, MAX_CLAIM_BYTES) {
            Ok(bytes) => bytes,
            Err(StoreError::Missing) => {
                return failed(PreflightFailure::MissingObject {
                    key: object.key.clone(),
                })
            }
            Err(error) => return failed(preflight_store("read_object", error)),
        };
        if bytes.len() as u64 != object.byte_len {
            return failed(PreflightFailure::LengthMismatch {
                key: object.key.clone(),
                declared: object.byte_len,
                actual: bytes.len() as u64,
            });
        }
        let Ok(claim) = Claim::decode(&bytes) else {
            return failed(PreflightFailure::InvalidObject {
                key: object.key.clone(),
                reason: "claim record is invalid".into(),
            });
        };
        if claim.library_id != snapshot.head.library_id
            || claim.resource_space_id != space
            || claim.digest != digest
        {
            return failed(PreflightFailure::InvalidObject {
                key: object.key.clone(),
                reason: "claim record contradicts its key or library".into(),
            });
        }
        match &claim.state {
            ClaimState::Held { .. } => costs.claims.held += 1,
            ClaimState::Complete { .. } => costs.claims.complete += 1,
            ClaimState::Abandoned {} => costs.claims.abandoned += 1,
        }
        costs.claims.bytes = costs.claims.bytes.saturating_add(object.byte_len);
        claim_keys.insert(object.key.clone());
        let held_valid = match (&claim.state, object.modified_epoch_secs) {
            (ClaimState::Held { ttl_seconds }, Some(modified)) => {
                modified.saturating_add(u64::from(*ttl_seconds)) > options.now_epoch_secs
            }
            (ClaimState::Held { .. }, None) => true,
            _ => false,
        };
        let protection = if held_valid {
            Some(ProtectionReason::Claim)
        } else if options.protection.protected_keys.contains(&object.key) {
            Some(ProtectionReason::PendingOrConflict)
        } else if active_targets.contains(object.key.as_str()) {
            Some(ProtectionReason::ActiveUpload)
        } else if within_grace(
            object.modified_epoch_secs,
            options.now_epoch_secs,
            options.grace_seconds,
        ) {
            Some(if object.modified_epoch_secs.is_some() {
                ProtectionReason::GracePeriod
            } else {
                ProtectionReason::UnknownAge
            })
        } else {
            None
        };
        if let Some(reason) = protection {
            protected.add(object.byte_len);
            orphans.push(Orphan {
                key: object.key.clone(),
                kind: OrphanKind::Claim,
                bytes: object.byte_len,
                token: object.token.clone(),
                modified_epoch_secs: object.modified_epoch_secs,
                category: SpaceCategory::Protected,
                protection: Some(reason),
            });
        } else {
            reclaimable.add(object.byte_len);
            orphans.push(Orphan {
                key: object.key.clone(),
                kind: OrphanKind::Claim,
                bytes: object.byte_len,
                token: object.token.clone(),
                modified_epoch_secs: object.modified_epoch_secs,
                category: SpaceCategory::Reclaimable,
                protection: None,
            });
            candidates.push(CleanupCandidate {
                key: object.key.clone(),
                kind: OrphanKind::Claim,
                byte_len: object.byte_len,
                token: object.token.clone(),
                modified_epoch_secs: object.modified_epoch_secs,
            });
        }
    }
    for object in objects.values() {
        if object.key == "head.json"
            || referenced_pages.contains_key(&object.key)
            || referenced_blobs.contains(&object.key)
            || claim_keys.contains(&object.key)
        {
            continue;
        }
        let key = parse_key(&object.key);
        let Some(kind) = orphan_kind(key) else {
            if key == ProtocolKey::Head {
                continue;
            }
            unknown_keys.push(UnknownObject {
                key: object.key.clone(),
                bytes: object.byte_len,
            });
            unknown.add(object.byte_len);
            continue;
        };
        if kind == OrphanKind::HistoricalPage {
            // Historical indexes share the pages/ namespace with data pages.
            // The typed decoder below enforces the smaller data-page limit.
            let bytes = match store.read_object(&object.key, MAX_INDEX_BYTES) {
                Ok(bytes) => bytes,
                Err(StoreError::Missing) => {
                    return failed(PreflightFailure::MissingObject {
                        key: object.key.clone(),
                    })
                }
                Err(error) => return failed(preflight_store("read_object", error)),
            };
            if bytes.len() as u64 != object.byte_len {
                return failed(PreflightFailure::LengthMismatch {
                    key: object.key.clone(),
                    declared: object.byte_len,
                    actual: bytes.len() as u64,
                });
            }
            if let Err(error) = validate_page_payload(&bytes) {
                return failed(PreflightFailure::InvalidObject {
                    key: object.key.clone(),
                    reason: format!("corrupt page payload: {error}"),
                });
            }
            costs.historical_pages.add(object.byte_len);
        } else if kind == OrphanKind::OldOriginal {
            costs.old_originals.add(object.byte_len);
        } else if kind == OrphanKind::Probe {
            costs.probes.add(object.byte_len);
        }
        let protection = if options.protection.protected_keys.contains(&object.key) {
            Some(ProtectionReason::PendingOrConflict)
        } else if active_targets.contains(object.key.as_str()) {
            Some(ProtectionReason::ActiveUpload)
        } else if within_grace(
            object.modified_epoch_secs,
            options.now_epoch_secs,
            options.grace_seconds,
        ) {
            Some(if object.modified_epoch_secs.is_some() {
                ProtectionReason::GracePeriod
            } else {
                ProtectionReason::UnknownAge
            })
        } else {
            None
        };
        if let Some(reason) = protection {
            protected.add(object.byte_len);
            orphans.push(Orphan {
                key: object.key.clone(),
                kind,
                bytes: object.byte_len,
                token: object.token.clone(),
                modified_epoch_secs: object.modified_epoch_secs,
                category: SpaceCategory::Protected,
                protection: Some(reason),
            });
        } else {
            reclaimable.add(object.byte_len);
            orphans.push(Orphan {
                key: object.key.clone(),
                kind,
                bytes: object.byte_len,
                token: object.token.clone(),
                modified_epoch_secs: object.modified_epoch_secs,
                category: SpaceCategory::Reclaimable,
                protection: None,
            });
            candidates.push(CleanupCandidate {
                key: object.key.clone(),
                kind,
                byte_len: object.byte_len,
                token: object.token.clone(),
                modified_epoch_secs: object.modified_epoch_secs,
            });
        }
    }

    let failure = if options.protection.complete {
        None
    } else {
        Some(PreflightFailure::ProtectionIncomplete)
    };
    if failure.is_some() {
        unknown.add_amount(reclaimable);
        reclaimable = SpaceAmount::default();
        candidates.clear();
        for orphan in &mut orphans {
            if orphan.category == SpaceCategory::Reclaimable {
                orphan.category = SpaceCategory::Unknown;
                orphan.protection = None;
            }
        }
    }
    let visible_bytes: u64 = objects.values().map(|object| object.byte_len).sum();
    let historical_version_bytes = version_usage.history.map(|history| history.bytes);
    let incomplete_multipart_bytes = if active_uploads.is_empty() {
        Some(0)
    } else {
        None
    };
    let versioning = version_usage.state;
    let total_physical_bytes = if versioning == VersioningState::Disabled
        && historical_version_bytes == Some(0)
        && incomplete_multipart_bytes == Some(0)
    {
        Some(visible_bytes)
    } else {
        None
    };
    SpacePreview {
        root,
        local: options.local,
        effective,
        protected,
        reclaimable,
        unknown,
        orphans,
        candidates,
        unknown_keys,
        costs,
        physical: PhysicalUsage {
            visible_logical_bytes: Some(visible_bytes),
            historical_version_bytes,
            incomplete_multipart_bytes,
            total_physical_bytes,
            versioning,
        },
        complete: failure.is_none(),
        failure,
        limitations,
    }
}

fn active_uploads(uploads: Vec<MultipartUpload>) -> Result<Vec<MultipartUpload>, PreflightFailure> {
    let mut seen = BTreeSet::new();
    for upload in &uploads {
        if upload.key.is_empty()
            || upload.key.len() > 1024
            || upload.upload_id.is_empty()
            || !seen.insert((upload.key.clone(), upload.upload_id.clone()))
        {
            return Err(PreflightFailure::EnumerationIncomplete {
                reason: "multipart upload listing is empty, duplicated or malformed".into(),
            });
        }
    }
    Ok(uploads)
}

fn version_usage(
    result: Result<VersionListing, StoreError>,
    limitations: &mut Vec<String>,
) -> VersionUsage {
    match result {
        Ok(listing) => {
            let mut entries = SpaceAmount::default();
            let mut history = SpaceAmount::default();
            for version in &listing.versions {
                entries.add(version.byte_len);
                if !version.is_latest || version.delete_marker {
                    history.add(version.byte_len);
                }
            }
            VersionUsage {
                state: listing.state,
                entries: Some(entries),
                history: Some(history),
            }
        }
        Err(error) => {
            limitations.push(format!("server versioning unavailable: {error}"));
            VersionUsage {
                state: VersioningState::Unknown,
                entries: None,
                history: None,
            }
        }
    }
}
