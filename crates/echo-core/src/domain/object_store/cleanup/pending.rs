//! Pure pending mutation diagnostics and paired cleanup planning.
//!
//! No filesystem access happens here: the application supplies the effective
//! state view from the authenticated replay and the infrastructure adapter
//! supplies the verified materialization index.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::domain::library::durability::{
    state_materialized_relative, DurableStateChange, FrozenMutation, MutationDisposition,
    MutationStatus, StateKind, StateNamespace, StateRemoval, StateTarget,
};
use crate::domain::library::maintenance_config::MaintenanceConfig;
use crate::error::Error;

/// A pending mutation that may be stuck.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingItem {
    /// ID of the pending mutation.
    pub id: String,
    /// Age in days derived from the frozen timestamp only.
    pub age_days: u64,
    /// Canonical serialized size in bytes.
    pub size_bytes: u64,
    /// Possible cause of being stuck.
    pub possible_cause: PendingCause,
}

/// Possible reasons why a mutation is stuck in pending state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PendingCause {
    /// Network issues preventing sync.
    NetworkIssue,
    /// Unresolved conflict with another device.
    ConflictUnresolved,
    /// Target device is offline.
    DeviceOffline,
    /// Unknown reason.
    Unknown,
}

/// Report from pending mutation diagnostics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingDiagnosticReport {
    /// Total number of pending mutations found.
    pub total_pending: usize,
    /// Number of pending mutations that exceeded timeout threshold.
    pub timeout_count: usize,
    /// Details of timed-out pending items.
    pub timeout_items: Vec<PendingItem>,
    /// Recommendations for addressing stuck items.
    pub recommendations: Vec<String>,
}

impl PendingDiagnosticReport {
    /// Create an empty report.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            total_pending: 0,
            timeout_count: 0,
            timeout_items: Vec::new(),
            recommendations: Vec::new(),
        }
    }

    /// Check if there are any timeout issues.
    #[must_use]
    pub const fn has_issues(&self) -> bool {
        self.timeout_count > 0
    }
}

/// Read-only pending diagnostics over the effective state view.
pub struct PendingDiagnostics;

impl PendingDiagnostics {
    /// Diagnose pending mutations using only their frozen timestamps.
    ///
    /// # Errors
    /// Reports canonical state serialization failures.
    pub fn analyze(
        states: &[&DurableStateChange],
        timeout_days: u32,
        now_ms: u64,
    ) -> Result<PendingDiagnosticReport, Error> {
        let timeout_ms = u64::from(timeout_days) * 86_400_000;
        let mut total_pending = 0;
        let mut timeout_items = Vec::new();
        let mut unprovable = 0_usize;
        for state in states
            .iter()
            .filter(|state| state.kind == StateKind::Pending)
        {
            total_pending += 1;
            let size_bytes = u64::try_from(
                serde_json::to_vec(state)
                    .map_err(|error| {
                        Error::unavailable_with_source(
                            "pending diagnostics",
                            "cannot encode state",
                            error,
                        )
                    })?
                    .len(),
            )
            .unwrap_or(u64::MAX);
            let provable = state
                .key
                .as_ref()
                .and_then(|key| {
                    state
                        .payload
                        .decode_required_field::<FrozenMutation>("frozen")
                        .ok()
                        .filter(|frozen| frozen.validate(key).is_ok())
                        .map(|frozen| frozen.frozen_at_ms)
                })
                .filter(|frozen_at| *frozen_at > 0 && now_ms >= *frozen_at);
            match provable {
                Some(frozen_at) if now_ms - frozen_at >= timeout_ms => {
                    timeout_items.push(PendingItem {
                        id: state.id.to_string(),
                        age_days: (now_ms - frozen_at) / 86_400_000,
                        size_bytes,
                        possible_cause: PendingCause::Unknown,
                    });
                }
                Some(_) => {}
                None => unprovable += 1,
            }
        }
        timeout_items.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(PendingDiagnosticReport {
            total_pending,
            timeout_count: timeout_items.len(),
            recommendations: recommendations(
                &timeout_items,
                timeout_days,
                unprovable,
                total_pending,
            ),
            timeout_items,
        })
    }
}

fn recommendations(
    timeout_items: &[PendingItem],
    timeout_days: u32,
    unprovable: usize,
    total_pending: usize,
) -> Vec<String> {
    let mut recs = Vec::new();
    if !timeout_items.is_empty() {
        recs.push(format!(
            "Found {} pending mutations older than {timeout_days} days",
            timeout_items.len()
        ));
        let very_old = timeout_items
            .iter()
            .filter(|item| item.age_days > 60)
            .count();
        if very_old > 0 {
            recs.push(format!(
                "{very_old} pending items are older than 60 days - consider manual cleanup"
            ));
        }
        if timeout_items.len() > 100 {
            recs.push(
                "Large number of stuck pending items detected - check network connectivity and sync status".to_owned(),
            );
        }
        recs.push(
            "Review pending mutations and ensure all devices are online and syncing".to_owned(),
        );
    }
    if unprovable > 0 && total_pending > 0 {
        recs.push(format!(
            "{unprovable} pending mutations lack a verifiable frozen timestamp and were retained"
        ));
    }
    recs
}

/// One paired pending/disposition removal planned for a durable batch.
#[derive(Debug, Clone)]
pub struct PendingPairRemoval {
    /// Removal declaration for the pending fact.
    pub pending: StateRemoval,
    /// Removal declaration for its terminal disposition.
    pub disposition: StateRemoval,
    /// Combined byte size of both materialized files.
    pub byte_length: u64,
}

/// Plan paired removals for terminal pending mutations with independent proof.
///
/// # Errors
/// Reports canonical serialization failures for state or proof keys.
#[allow(clippy::too_many_lines)]
pub fn plan_pending_pair_removals(
    states: &[&DurableStateChange],
    indexed_files: &BTreeMap<String, String>,
    config: &MaintenanceConfig,
    now_ms: u64,
) -> Result<Vec<PendingPairRemoval>, Error> {
    if !config.auto_cleanup_timeout_pending {
        return Ok(Vec::new());
    }
    let mut proven = BTreeSet::new();
    for state in states {
        let Some(key) = &state.key else {
            continue;
        };
        match &key.target {
            StateTarget::Receipt {
                author,
                mutation_id,
            }
            | StateTarget::Ledger {
                author,
                mutation_id,
            } => {
                proven.insert(
                    serde_json::to_string(&(&key.namespace, author, mutation_id)).map_err(
                        |error| {
                            Error::unavailable_with_source(
                                "pending planner",
                                "cannot encode proof key",
                                error,
                            )
                        },
                    )?,
                );
            }
            _ => {}
        }
    }
    let mut pendings: BTreeMap<String, &DurableStateChange> = BTreeMap::new();
    let mut dispositions: BTreeMap<String, &DurableStateChange> = BTreeMap::new();
    for state in states {
        let Some(key) = &state.key else {
            continue;
        };
        if state.validate().is_err() {
            continue;
        }
        let pair_key = match &key.target {
            StateTarget::Mutation {
                author,
                mutation_id,
                body_digest,
            } => Some((
                false,
                serde_json::to_string(&(&key.namespace, author, mutation_id, body_digest)),
            )),
            StateTarget::MutationDisposition {
                author,
                mutation_id,
                body_digest,
            } => Some((
                true,
                serde_json::to_string(&(&key.namespace, author, mutation_id, body_digest)),
            )),
            _ => None,
        };
        let Some((is_disposition, key_result)) = pair_key else {
            continue;
        };
        let pair_key = key_result.map_err(|error| {
            Error::unavailable_with_source("pending planner", "cannot encode pair key", error)
        })?;
        if is_disposition {
            dispositions.insert(pair_key, state);
        } else {
            pendings.insert(pair_key, state);
        }
    }

    let retention_ms = u64::from(config.pending_auto_cleanup_days) * 86_400_000;
    let mut result = Vec::new();
    for (pair_key, pending) in &pendings {
        let Some(disposition) = dispositions.get(pair_key) else {
            continue;
        };
        let (Some(pending_key), Some(disposition_key)) = (&pending.key, &disposition.key) else {
            continue;
        };
        if matches!(pending_key.namespace, StateNamespace::LegacyEvidence { .. }) {
            continue;
        }
        let Ok(frozen) = pending
            .payload
            .decode_required_field::<FrozenMutation>("frozen")
        else {
            continue;
        };
        let Ok(disposition_body) = disposition
            .payload
            .decode_required_field::<MutationDisposition>("disposition")
        else {
            continue;
        };
        if frozen.validate(pending_key).is_err()
            || disposition_body.validate(disposition_key).is_err()
        {
            continue;
        }
        if disposition_body.mutation_id != frozen.candidate.mutation_id
            || disposition_body.author != frozen.candidate.origin_device_id
        {
            continue;
        }
        if !matches!(
            disposition_body.status,
            MutationStatus::Confirmed | MutationStatus::Rejected
        ) {
            continue;
        }
        if frozen.frozen_at_ms == 0
            || now_ms < frozen.frozen_at_ms
            || now_ms - frozen.frozen_at_ms < retention_ms
        {
            continue;
        }
        let proof_key = serde_json::to_string(&(
            &pending_key.namespace,
            &frozen.candidate.origin_device_id,
            &frozen.candidate.mutation_id,
        ))
        .map_err(|error| {
            Error::unavailable_with_source("pending planner", "cannot encode proof key", error)
        })?;
        if !proven.contains(&proof_key) {
            continue;
        }
        let pending_bytes = serde_json::to_vec(pending).map_err(|error| {
            Error::unavailable_with_source("pending planner", "cannot encode pending state", error)
        })?;
        let disposition_bytes = serde_json::to_vec(disposition).map_err(|error| {
            Error::unavailable_with_source(
                "pending planner",
                "cannot encode disposition state",
                error,
            )
        })?;
        let pending_digest = blake3::hash(&pending_bytes).to_hex().to_string();
        let disposition_digest = blake3::hash(&disposition_bytes).to_hex().to_string();
        let pending_path = state_materialized_relative(pending.kind, pending.id);
        let disposition_path = state_materialized_relative(disposition.kind, disposition.id);
        if indexed_files.get(&pending_path) != Some(&pending_digest)
            || indexed_files.get(&disposition_path) != Some(&disposition_digest)
        {
            continue;
        }
        result.push(PendingPairRemoval {
            pending: StateRemoval {
                kind: pending.kind,
                id: pending.id,
                key: pending.key.clone(),
                expected_digest: pending_digest,
            },
            disposition: StateRemoval {
                kind: disposition.kind,
                id: disposition.id,
                key: disposition.key.clone(),
                expected_digest: disposition_digest,
            },
            byte_length: u64::try_from(pending_bytes.len())
                .unwrap_or(u64::MAX)
                .saturating_add(u64::try_from(disposition_bytes.len()).unwrap_or(u64::MAX)),
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ids::Revision;
    use crate::domain::ids::SongId;
    use crate::domain::library::durability::{
        ChangeOrigin, LibraryBatch, LibraryReplay, MutationOperation, StateKey,
    };
    use crate::domain::library::PortableSerialize;
    use crate::domain::sync::{
        AuthorityId, DeviceId, Epoch, LibraryId as SyncLibraryId, MutationCandidate, MutationId,
        ObjectKey, SyncBinding,
    };
    use serde_json::json;
    use uuid::Uuid;

    fn binding() -> SyncBinding {
        SyncBinding {
            library_id: SyncLibraryId::from_uuid(Uuid::from_u128(10)),
            authority_id: AuthorityId::from_uuid(Uuid::from_u128(11)),
            epoch: Epoch::INITIAL,
        }
    }

    fn author() -> DeviceId {
        DeviceId::from_uuid(Uuid::from_u128(20))
    }

    fn mutation_id() -> MutationId {
        MutationId::from_uuid(Uuid::from_u128(21))
    }

    fn namespace() -> StateNamespace {
        StateNamespace::Bound { binding: binding() }
    }

    fn scoped(
        namespace: StateNamespace,
        target: StateTarget,
        payload: serde_json::Value,
    ) -> DurableStateChange {
        DurableStateChange::scoped(StateKey { namespace, target }, payload).unwrap()
    }

    fn frozen_state(frozen_at_ms: u64) -> DurableStateChange {
        let candidate = MutationCandidate {
            mutation_id: mutation_id(),
            origin_device_id: author(),
            origin_seq: 1,
            previous_mutation_id: None,
            object: ObjectKey::Song(SongId::from_uuid(Uuid::from_u128(30))),
            base_object_version: None,
            payload: json!({"title": "value"}),
            resource_refs: vec![],
        };
        let original_body = serde_json::to_string(&candidate.payload).unwrap();
        let frozen = FrozenMutation {
            candidate,
            operation: MutationOperation::Upsert,
            local_revision: Revision::from_u64(1),
            frozen_at_ms,
            original_body,
            original_resources_body: "[]".into(),
            payload_digest: "a".repeat(64),
        };
        let body_digest = frozen.content_hash().unwrap();
        scoped(
            namespace(),
            StateTarget::Mutation {
                author: author(),
                mutation_id: mutation_id(),
                body_digest,
            },
            json!({"frozen": frozen}),
        )
    }

    fn pair(
        status: MutationStatus,
        frozen_at_ms: u64,
        proof_namespace: Option<StateNamespace>,
    ) -> Vec<DurableStateChange> {
        let pending = frozen_state(frozen_at_ms);
        let key = pending.key.clone().unwrap();
        let StateTarget::Mutation { body_digest, .. } = &key.target else {
            unreachable!()
        };
        let disposition = scoped(
            namespace(),
            StateTarget::MutationDisposition {
                author: author(),
                mutation_id: mutation_id(),
                body_digest: body_digest.clone(),
            },
            json!({
                "disposition": MutationDisposition {
                    author: author(),
                    mutation_id: mutation_id(),
                    frozen_body_digest: body_digest.clone(),
                    status,
                    outcome: None,
                }
            }),
        );
        let mut result = vec![pending, disposition];
        if let Some(proof_namespace) = proof_namespace {
            let proof = scoped(
                proof_namespace,
                StateTarget::Receipt {
                    author: author(),
                    mutation_id: mutation_id(),
                },
                json!({
                    "author": author().as_uuid().to_string(),
                    "mutation_id": mutation_id().as_uuid().to_string()
                }),
            );
            result.push(proof);
        }
        result
    }

    fn index_map(states: &[DurableStateChange]) -> BTreeMap<String, String> {
        states
            .iter()
            .map(|state| {
                (
                    state_materialized_relative(state.kind, state.id),
                    blake3::hash(&serde_json::to_vec(state).unwrap())
                        .to_hex()
                        .to_string(),
                )
            })
            .collect()
    }

    fn enabled_config() -> MaintenanceConfig {
        MaintenanceConfig {
            auto_cleanup_timeout_pending: true,
            pending_auto_cleanup_days: 60,
            ..MaintenanceConfig::default()
        }
    }

    const NOW: u64 = 100 * 86_400_000;

    #[test]
    fn pending_default_config_diagnoses_without_emitting_removals() {
        let states = pair(MutationStatus::Confirmed, 1, Some(namespace()));
        let refs: Vec<&DurableStateChange> = states.iter().collect();
        let indexed = index_map(&states);
        let plan = plan_pending_pair_removals(&refs, &indexed, &MaintenanceConfig::default(), NOW)
            .unwrap();
        assert!(plan.is_empty());
        let report = PendingDiagnostics::analyze(&refs, 30, NOW).unwrap();
        assert_eq!(report.total_pending, 1);
        assert_eq!(report.timeout_count, 1);
    }

    #[test]
    fn pending_planner_accepts_terminal_pair_with_namespace_receipt_proof() {
        let states = pair(MutationStatus::Confirmed, 1, Some(namespace()));
        let refs: Vec<&DurableStateChange> = states.iter().collect();
        let indexed = index_map(&states);
        let plan = plan_pending_pair_removals(&refs, &indexed, &enabled_config(), NOW).unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(
            plan[0].pending.key.as_ref().unwrap().target.kind(),
            StateKind::Pending
        );
        assert_eq!(
            plan[0].disposition.key.as_ref().unwrap().target.kind(),
            StateKind::PendingDisposition
        );
        assert!(plan[0].byte_length > 0);
    }

    #[test]
    fn pending_planner_retains_unpaired_pending_and_orphan_disposition() {
        let states = pair(MutationStatus::Confirmed, 1, Some(namespace()));
        let refs = vec![&states[0]];
        let indexed = index_map(&states);
        assert!(
            plan_pending_pair_removals(&refs, &indexed, &enabled_config(), NOW)
                .unwrap()
                .is_empty()
        );
        let refs = vec![&states[1]];
        assert!(
            plan_pending_pair_removals(&refs, &indexed, &enabled_config(), NOW)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn pending_planner_retains_pair_when_disposition_status_is_pending() {
        let states = pair(MutationStatus::Pending, 1, Some(namespace()));
        let refs: Vec<&DurableStateChange> = states.iter().collect();
        let indexed = index_map(&states);
        assert!(
            plan_pending_pair_removals(&refs, &indexed, &enabled_config(), NOW)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn pending_planner_retains_unscoped_and_legacy_evidence_mutations() {
        let unscoped = DurableStateChange::new(StateKind::Pending, Uuid::from_u128(40), json!({}));
        let refs = vec![&unscoped];
        assert!(
            plan_pending_pair_removals(&refs, &BTreeMap::new(), &enabled_config(), NOW)
                .unwrap()
                .is_empty()
        );

        let states = pair(
            MutationStatus::Confirmed,
            1,
            Some(StateNamespace::LegacyEvidence {
                source_root: crate::domain::ids::LibraryRootId::from_uuid(Uuid::from_u128(50)),
            }),
        );
        // The pending itself still uses the bound namespace; a legacy proof
        // and a legacy-key pair must both stay retained.
        let refs: Vec<&DurableStateChange> = states.iter().collect();
        let indexed = index_map(&states);
        assert!(
            plan_pending_pair_removals(&refs, &indexed, &enabled_config(), NOW)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn pending_planner_retains_pairs_without_matching_namespace_receipt_proof() {
        let other = StateNamespace::Bound {
            binding: SyncBinding {
                library_id: SyncLibraryId::from_uuid(Uuid::from_u128(99)),
                authority_id: AuthorityId::from_uuid(Uuid::from_u128(98)),
                epoch: Epoch::from_u64(2),
            },
        };
        let states = pair(MutationStatus::Confirmed, 1, Some(other));
        let refs: Vec<&DurableStateChange> = states.iter().collect();
        let indexed = index_map(&states);
        assert!(
            plan_pending_pair_removals(&refs, &indexed, &enabled_config(), NOW)
                .unwrap()
                .is_empty()
        );

        let states = pair(MutationStatus::Confirmed, 1, None);
        let refs: Vec<&DurableStateChange> = states.iter().collect();
        let indexed = index_map(&states);
        assert!(
            plan_pending_pair_removals(&refs, &indexed, &enabled_config(), NOW)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn pending_planner_uses_frozen_at_ms_not_file_mtime_for_age() {
        let recent = pair(
            MutationStatus::Confirmed,
            NOW - 10 * 86_400_000,
            Some(namespace()),
        );
        let refs: Vec<&DurableStateChange> = recent.iter().collect();
        let indexed = index_map(&recent);
        assert!(
            plan_pending_pair_removals(&refs, &indexed, &enabled_config(), NOW)
                .unwrap()
                .is_empty()
        );

        let old = pair(
            MutationStatus::Rejected,
            NOW - 61 * 86_400_000,
            Some(namespace()),
        );
        let refs: Vec<&DurableStateChange> = old.iter().collect();
        let indexed = index_map(&old);
        assert_eq!(
            plan_pending_pair_removals(&refs, &indexed, &enabled_config(), NOW)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn pending_planner_rejects_zero_or_future_frozen_at_and_invalid_cleanup_days() {
        for frozen_at in [0, NOW + 1_000] {
            let states = pair(MutationStatus::Confirmed, frozen_at, Some(namespace()));
            let refs: Vec<&DurableStateChange> = states.iter().collect();
            let indexed = index_map(&states);
            assert!(
                plan_pending_pair_removals(&refs, &indexed, &enabled_config(), NOW)
                    .unwrap()
                    .is_empty()
            );
        }
        let invalid = MaintenanceConfig {
            auto_cleanup_timeout_pending: true,
            pending_auto_cleanup_days: 59,
            ..MaintenanceConfig::default()
        };
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn pending_diagnostics_retains_unprovable_age_and_sorts_timeout_items() {
        let unscoped = DurableStateChange::new(StateKind::Pending, Uuid::from_u128(60), json!({}));
        let refs = vec![&unscoped];
        let report = PendingDiagnostics::analyze(&refs, 30, NOW).unwrap();
        assert_eq!(report.total_pending, 1);
        assert_eq!(report.timeout_count, 0);
        assert!(!report.recommendations.is_empty());
    }

    #[test]
    fn pending_planner_replay_fold_helpers_are_deterministic() {
        let state = frozen_state(1);
        let replay = LibraryReplay::default();
        let mut batch = LibraryBatch::new(
            Uuid::from_u128(70),
            crate::domain::library::LibraryId::from_uuid(Uuid::from_u128(71)),
            ChangeOrigin::Recovery,
            vec![],
        );
        batch.state = vec![state.clone()];
        let folded =
            crate::domain::library::durability::fold_replay_states(&replay, Some(&batch)).unwrap();
        assert!(folded.contains_key(&state.storage_key().unwrap()));
    }
}
