//! User-visible recovery evidence. No database details or original payloads cross IPC.
use super::library_durability::{LibraryDurabilityOutcomeDto, LibraryDurabilityReasonDto};
use echo_core::application::ports::StrictAuditOutcome;
use echo_core::domain::library::durability::{
    LibraryProjectionStatus, ProjectionTarget, ProjectionUnresolvedReason, StateNamespace,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecoveryIssueReasonDto {
    MissingSong,
    MissingPlaylist,
    IdentityConflict,
    TombstonedDependency,
    MissingSyncDependency,
    AmbiguousMutationVersion,
    InvalidStateFact,
    UnverifiedConfirmationMetadata,
    RequiresStateRecovery,
}

impl From<ProjectionUnresolvedReason> for RecoveryIssueReasonDto {
    fn from(reason: ProjectionUnresolvedReason) -> Self {
        match reason {
            ProjectionUnresolvedReason::MissingSong => Self::MissingSong,
            ProjectionUnresolvedReason::MissingPlaylist => Self::MissingPlaylist,
            ProjectionUnresolvedReason::IdentityConflict => Self::IdentityConflict,
            ProjectionUnresolvedReason::TombstonedDependency => Self::TombstonedDependency,
            ProjectionUnresolvedReason::MissingSyncDependency => Self::MissingSyncDependency,
            ProjectionUnresolvedReason::AmbiguousMutationVersion => Self::AmbiguousMutationVersion,
            ProjectionUnresolvedReason::InvalidStateFact => Self::InvalidStateFact,
            ProjectionUnresolvedReason::UnverifiedConfirmationMetadata => {
                Self::UnverifiedConfirmationMetadata
            }
            ProjectionUnresolvedReason::RequiresStateRecovery => Self::RequiresStateRecovery,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryRecoveryIssueDto {
    /// Opaque stable typed identity for matching details across recovery attempts.
    pub target: String,
    pub reason: RecoveryIssueReasonDto,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryRecoveryStatusDto {
    pub root: String,
    pub read_only: bool,
    pub directory_head_seq: u64,
    pub projected_seq: u64,
    pub needs_projection: bool,
    /// No verified directory commit exists: historical completeness is not proven.
    pub legacy_unverified: bool,
    pub issues: Vec<LibraryRecoveryIssueDto>,
    pub outcome: LibraryDurabilityOutcomeDto,
    /// The deferred strict byte audit that follows startup's incremental
    /// catch-up. `failed` carries only the adapter's stable error code.
    pub strict_audit: StrictAuditDto,
}

/// Diagnostic state of the background strict byte audit.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StrictAuditDto {
    pub scheduled: bool,
    pub pending: bool,
    pub passed: bool,
    pub failed_code: Option<String>,
}

impl From<StrictAuditOutcome> for StrictAuditDto {
    fn from(outcome: StrictAuditOutcome) -> Self {
        match outcome {
            StrictAuditOutcome::NotScheduled => Self::default(),
            StrictAuditOutcome::Pending => Self {
                scheduled: true,
                pending: true,
                passed: false,
                failed_code: None,
            },
            StrictAuditOutcome::Passed => Self {
                scheduled: true,
                pending: false,
                passed: true,
                failed_code: None,
            },
            StrictAuditOutcome::Failed(code) => Self {
                scheduled: true,
                pending: false,
                passed: false,
                failed_code: Some(code),
            },
        }
    }
}

impl LibraryRecoveryStatusDto {
    pub(crate) fn from_projection(
        root: String,
        read_only: bool,
        head: u64,
        status: LibraryProjectionStatus,
        strict_audit: StrictAuditOutcome,
    ) -> Result<Self, echo_core::error::Error> {
        let mut issues = Vec::new();
        for issue in status.unresolved {
            // Sync protocol facts are intentionally handled by the sync
            // recovery flow, not by catalog projection. Do not report them as
            // lost/pending music records in the library recovery panel.
            let is_bound_sync_state = matches!(
                &issue.target,
                ProjectionTarget::ScopedState { key }
                    if matches!(
                        &key.namespace,
                        StateNamespace::Bound { .. }
                            | StateNamespace::LegacyEvidence { .. }
                            | StateNamespace::LocalUnbound { .. }
                    )
            );
            if is_bound_sync_state {
                continue;
            }
            issues.push(LibraryRecoveryIssueDto {
                target: serde_json::to_string(&issue.target).map_err(|source| {
                    echo_core::error::Error::unavailable_with_source(
                        "recovery status",
                        "cannot encode typed identity",
                        source,
                    )
                })?,
                reason: issue.reason.into(),
            });
        }
        let has_unresolved = !issues.is_empty();
        let outcome = if head == 0 {
            LibraryDurabilityOutcomeDto::RecoveryPartial {
                reason: LibraryDurabilityReasonDto::LegacyUnverified,
            }
        } else if has_unresolved {
            LibraryDurabilityOutcomeDto::RecoveryPartial {
                reason: LibraryDurabilityReasonDto::UnresolvedProjection,
            }
        } else if head > status.applied_library_commit_seq {
            LibraryDurabilityOutcomeDto::SavedPendingProjection {
                operation_id: None,
                reason: LibraryDurabilityReasonDto::ProjectionPending,
            }
        } else {
            LibraryDurabilityOutcomeDto::Complete { operation_id: None }
        };
        Ok(Self {
            root,
            read_only,
            directory_head_seq: head,
            projected_seq: status.applied_library_commit_seq,
            needs_projection: head > status.applied_library_commit_seq,
            legacy_unverified: head == 0,
            issues,
            outcome,
            strict_audit: strict_audit.into(),
        })
    }
}
