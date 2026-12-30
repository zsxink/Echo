//! Pure tombstone retention rules for automatic maintenance.
//!
//! Reading indexes, digests and file metadata belongs to the infrastructure
//! adapter. This module only decides which already-verified typed tombstones
//! are eligible for retirement.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use crate::domain::library::durability::RecordRemoval;
use crate::domain::library::{PortableRecord, PortableRecordDocument, RecordKind};
use crate::domain::sync::{DeviceSyncProgress, SyncBinding};

/// Device-confirmation evidence used to decide whether a tombstone is reclaimable.
#[derive(Debug, Clone, Default)]
pub struct SyncStateVerifier {
    mode: VerificationMode,
}

#[derive(Debug, Clone, Default)]
enum VerificationMode {
    #[default]
    Unknown,
    Standalone,
    Synchronized {
        binding: SyncBinding,
        devices: Vec<DeviceSyncProgress>,
    },
}

impl SyncStateVerifier {
    /// No sync target is configured for this library.
    #[must_use]
    pub const fn standalone() -> Self {
        Self {
            mode: VerificationMode::Standalone,
        }
    }

    /// Evidence is unavailable, so every synchronized tombstone is retained.
    #[must_use]
    pub const fn unknown() -> Self {
        Self {
            mode: VerificationMode::Unknown,
        }
    }

    /// Use the active binding and every known device's durable applied cursor.
    #[must_use]
    pub const fn synchronized(binding: SyncBinding, devices: Vec<DeviceSyncProgress>) -> Self {
        Self {
            mode: VerificationMode::Synchronized { binding, devices },
        }
    }

    /// Whether the document is proven applied by every relevant device.
    #[must_use]
    pub fn is_synced(&self, document: &PortableRecordDocument) -> bool {
        match &self.mode {
            VerificationMode::Unknown => false,
            VerificationMode::Standalone => true,
            VerificationMode::Synchronized { binding, devices } => {
                let Some(metadata) = document.sync_metadata() else {
                    return false;
                };
                if metadata.binding != *binding {
                    return false;
                }
                let required = metadata.object_version.commit_seq();
                if required.as_u64() == 0 {
                    return false;
                }
                devices.iter().all(|device| {
                    device.checkpoint.binding == *binding && device.checkpoint.sequence >= required
                })
            }
        }
    }
}

/// One indexed typed tombstone whose disk bytes matched the index at planning.
#[derive(Debug, Clone)]
pub struct TombstoneCandidate {
    /// Parsed tombstone document.
    pub document: PortableRecordDocument,
    /// BLAKE3 digest of the materialized file bytes.
    pub expected_digest: String,
    /// Materialized file byte length.
    pub byte_length: u64,
    /// File modification time, used only for the retention window.
    pub modified: SystemTime,
    /// Current digest recorded in the materialization index.
    pub indexed_digest: String,
}

/// Read-only inventory used by the maintenance planner.
#[derive(Debug, Clone, Default)]
pub struct RemovalInventory {
    /// Verified materialization index path to digest.
    pub indexed_files: BTreeMap<String, String>,
    /// Typed tombstones whose index digest matched their disk bytes.
    pub tombstones: Vec<TombstoneCandidate>,
}

/// One tombstone eligible to be retired through a durable batch.
#[derive(Debug, Clone)]
pub struct PlannedTombstoneRemoval {
    /// Exact durable removal declaration.
    pub removal: RecordRemoval,
    /// Bytes freed once the removal commits.
    pub byte_length: u64,
}

/// Result of tombstone retention planning.
#[derive(Debug, Clone, Default)]
pub struct TombstoneRetentionPlan {
    /// Eligible removals in deterministic order.
    pub items: Vec<PlannedTombstoneRemoval>,
    /// Candidates retained for missing proofs or age.
    pub skipped_count: usize,
}

/// Plan retirement for indexed tombstones proven old enough and fully synced.
#[must_use]
pub fn plan_tombstone_removals(
    candidates: &[TombstoneCandidate],
    retention_days: u32,
    now: SystemTime,
    sync_state: &SyncStateVerifier,
) -> TombstoneRetentionPlan {
    let retention = Duration::from_secs(u64::from(retention_days) * 86_400);
    let mut plan = TombstoneRetentionPlan::default();
    for candidate in candidates {
        let PortableRecord::Tombstone(tombstone) = candidate.document.record() else {
            plan.skipped_count += 1;
            continue;
        };
        let eligible = !tombstone.object_uuid.is_nil()
            && tombstone.deleted_kind != RecordKind::Tombstone
            && candidate.indexed_digest == candidate.expected_digest
            && now
                .duration_since(candidate.modified)
                .is_ok_and(|elapsed| elapsed >= retention)
            && sync_state.is_synced(&candidate.document);
        if eligible {
            plan.items.push(PlannedTombstoneRemoval {
                removal: RecordRemoval {
                    kind: RecordKind::Tombstone,
                    object_uuid: tombstone.object_uuid,
                    deleted_kind: Some(tombstone.deleted_kind),
                    expected_digest: candidate.expected_digest.clone(),
                },
                byte_length: candidate.byte_length,
            });
        } else {
            plan.skipped_count += 1;
        }
    }
    plan.items.sort_by(|left, right| {
        (left.removal.deleted_kind, left.removal.object_uuid)
            .cmp(&(right.removal.deleted_kind, right.removal.object_uuid))
    });
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ids::Revision;
    use crate::domain::library::{
        DeviceId, HybridLogicalClock, PortableRecordEnvelope, PortableSyncMetadata, TombstoneRecord,
    };
    use crate::domain::sync::{
        AuthorityId, CommitCheckpoint, CommitSeq, DeviceId as SyncDeviceId, Epoch,
        LibraryId as SyncLibraryId, ObjectVersion,
    };
    use std::time::UNIX_EPOCH;
    use uuid::Uuid;

    fn tombstone_record(uuid_value: u128) -> TombstoneRecord {
        TombstoneRecord {
            object_uuid: Uuid::from_u128(uuid_value),
            deleted_kind: RecordKind::Favorite,
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::from_uuid(Uuid::from_u128(100)),
            hlc: HybridLogicalClock::default(),
        }
    }

    fn binding() -> SyncBinding {
        SyncBinding {
            library_id: SyncLibraryId::from_uuid(Uuid::from_u128(10)),
            authority_id: AuthorityId::from_uuid(Uuid::from_u128(11)),
            epoch: Epoch::INITIAL,
        }
    }

    fn document_for(
        uuid_value: u128,
        sequence: u64,
        binding: SyncBinding,
    ) -> PortableRecordDocument {
        let mut record = tombstone_record(uuid_value);
        record.object_uuid = Uuid::from_u128(uuid_value);
        let metadata = PortableSyncMetadata {
            binding,
            object_version: ObjectVersion::from_commit_seq(CommitSeq::from_u64(sequence)),
            aliases: Vec::new(),
        };
        PortableRecordDocument::V2(
            PortableRecordEnvelope::new(PortableRecord::Tombstone(record), Some(metadata)).unwrap(),
        )
    }

    fn document(sequence: u64, binding: SyncBinding) -> PortableRecordDocument {
        document_for(1, sequence, binding)
    }

    fn progress(device: u128, sequence: u64, binding: SyncBinding) -> DeviceSyncProgress {
        DeviceSyncProgress {
            device: SyncDeviceId::from_uuid(Uuid::from_u128(device)),
            checkpoint: CommitCheckpoint {
                binding,
                sequence: CommitSeq::from_u64(sequence),
                digest: [0; 32],
            },
        }
    }

    fn make_candidate(
        document: PortableRecordDocument,
        modified: SystemTime,
        indexed_digest: &str,
    ) -> TombstoneCandidate {
        TombstoneCandidate {
            document,
            expected_digest: "a".repeat(64),
            byte_length: 42,
            modified,
            indexed_digest: indexed_digest.to_owned(),
        }
    }

    #[test]
    fn verifier_requires_confirmation_from_every_device() {
        let binding = binding();
        let document = document(5, binding);
        let verifier = SyncStateVerifier::synchronized(
            binding,
            vec![progress(1, 5, binding), progress(2, 4, binding)],
        );
        assert!(!verifier.is_synced(&document));
        let verifier = SyncStateVerifier::synchronized(
            binding,
            vec![progress(1, 5, binding), progress(2, 5, binding)],
        );
        assert!(verifier.is_synced(&document));
        let legacy = PortableRecordDocument::V1(PortableRecord::Tombstone(tombstone_record(1)));
        assert!(!verifier.is_synced(&legacy));
        assert!(SyncStateVerifier::standalone().is_synced(&legacy));
        assert!(!SyncStateVerifier::unknown().is_synced(&document));
    }

    #[test]
    fn tombstone_planner_retains_when_sync_state_unknown_or_unconfirmed() {
        let now = SystemTime::now();
        let modified = now - Duration::from_secs(60 * 86_400);
        let binding = binding();
        let candidate = make_candidate(document(5, binding), modified, &"a".repeat(64));
        for verifier in [
            SyncStateVerifier::unknown(),
            SyncStateVerifier::synchronized(binding, vec![progress(1, 4, binding)]),
        ] {
            let plan =
                plan_tombstone_removals(std::slice::from_ref(&candidate), 30, now, &verifier);
            assert!(plan.items.is_empty());
            assert_eq!(plan.skipped_count, 1);
        }
    }

    #[test]
    fn tombstone_planner_retains_missing_metadata_and_unsynced_devices() {
        let now = SystemTime::now();
        let modified = now - Duration::from_secs(60 * 86_400);
        let binding = binding();
        let legacy = PortableRecordDocument::V1(PortableRecord::Tombstone(tombstone_record(1)));
        let candidate = make_candidate(legacy, modified, &"a".repeat(64));
        let verifier = SyncStateVerifier::synchronized(
            binding,
            vec![progress(1, 5, binding), progress(2, 5, binding)],
        );
        let plan = plan_tombstone_removals(&[candidate], 30, now, &verifier);
        assert!(plan.items.is_empty());
        assert_eq!(plan.skipped_count, 1);

        let missing_device =
            SyncStateVerifier::synchronized(binding, vec![progress(1, 4, binding)]);
        let candidate = make_candidate(document(5, binding), modified, &"a".repeat(64));
        assert!(
            plan_tombstone_removals(&[candidate], 30, now, &missing_device)
                .items
                .is_empty()
        );
    }

    #[test]
    fn tombstone_planner_accepts_only_indexed_synced_old_enough_targets() {
        let now = SystemTime::now();
        let binding = binding();
        let verifier = SyncStateVerifier::synchronized(
            binding,
            vec![progress(1, 5, binding), progress(2, 5, binding)],
        );
        let old = now - Duration::from_secs(30 * 86_400);
        let accepted = make_candidate(document(5, binding), old, &"a".repeat(64));
        let plan = plan_tombstone_removals(&[accepted], 30, now, &verifier);
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.skipped_count, 0);
        assert_eq!(plan.items[0].byte_length, 42);
        assert_eq!(plan.items[0].removal.kind, RecordKind::Tombstone);
        assert_eq!(
            plan.items[0].removal.deleted_kind,
            Some(RecordKind::Favorite)
        );

        // Index digest drift is retained.
        let drifted = make_candidate(document(5, binding), old, &"b".repeat(64));
        assert!(plan_tombstone_removals(&[drifted], 30, now, &verifier)
            .items
            .is_empty());

        // One second short of the retention window is retained.
        let just_new = now - Duration::from_secs(30 * 86_400 - 1);
        let candidate = make_candidate(document(5, binding), just_new, &"a".repeat(64));
        assert!(plan_tombstone_removals(&[candidate], 30, now, &verifier)
            .items
            .is_empty());

        // Clock rollback retains.
        let future = now + Duration::from_secs(1);
        let candidate = make_candidate(document(5, binding), future, &"a".repeat(64));
        assert!(plan_tombstone_removals(&[candidate], 30, now, &verifier)
            .items
            .is_empty());
    }

    #[test]
    fn tombstone_planner_orders_deterministically() {
        let now = SystemTime::now();
        let binding = binding();
        let verifier = SyncStateVerifier::standalone();
        let old = UNIX_EPOCH + Duration::from_secs(1);
        let high = make_candidate(document_for(9, 5, binding), old, &"a".repeat(64));
        let low = make_candidate(document_for(2, 5, binding), old, &"a".repeat(64));
        let plan = plan_tombstone_removals(&[high, low], 1, now, &verifier);
        assert_eq!(plan.items.len(), 2);
        assert_eq!(plan.items[0].removal.object_uuid, Uuid::from_u128(2));
        assert_eq!(plan.items[1].removal.object_uuid, Uuid::from_u128(9));
    }
}
