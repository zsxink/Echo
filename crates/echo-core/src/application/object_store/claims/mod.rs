//! Upload claim coordination: local task merging, conditional claim
//! acquisition, holder recheck, guarded transfer, completion and reclaim.
//! Transport-specific conditional requests live behind [`ClaimStore`] and
//! [`OriginalTransfer`] ports.
pub mod plan;
mod session;
pub mod tracker;

pub use plan::{TransferPlan, TransferTask};
pub use tracker::{TaskBegin, TransferState};

use crate::application::ports::object_store::claims::{
    ClaimGuard, ClaimStore, OriginalTransfer, UploadedOriginal,
};
use crate::application::ports::object_store::{Snapshot, StoreError, VersionStore};
use crate::application::ports::Clock;
use crate::domain::object_store::claims::{
    claim_stage, ClaimStage, TransferKey, DEFAULT_CLAIM_TTL_SECONDS,
    DEFAULT_RENEW_INTERVAL_SECONDS, DEFAULT_TAKEOVER_MARGIN_SECONDS, DEFAULT_WAIT_BACKOFF_SECONDS,
};
use crate::domain::object_store::{Claim, Digest, Record, Resource};
use std::time::Duration;
use uuid::Uuid;

/// Timing policy for claim renewal, takeover and waiter retry hints.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClaimPolicy {
    pub ttl_seconds: u32,
    pub renew_interval: Duration,
    pub takeover_margin: Duration,
    pub wait_backoff: Duration,
}

impl Default for ClaimPolicy {
    fn default() -> Self {
        Self {
            ttl_seconds: DEFAULT_CLAIM_TTL_SECONDS,
            renew_interval: Duration::from_secs(DEFAULT_RENEW_INTERVAL_SECONDS),
            takeover_margin: Duration::from_secs(DEFAULT_TAKEOVER_MARGIN_SECONDS),
            wait_backoff: Duration::from_secs(DEFAULT_WAIT_BACKOFF_SECONDS),
        }
    }
}

impl ClaimPolicy {
    fn validate(self) -> Result<Self, ClaimError> {
        let ttl = Duration::from_secs(u64::from(self.ttl_seconds));
        if !(1..=3600).contains(&self.ttl_seconds)
            || self.renew_interval.is_zero()
            || self.renew_interval >= ttl
            || self.takeover_margin.is_zero()
            || self.wait_backoff.is_zero()
        {
            return Err(ClaimError::InvalidPolicy);
        }
        Ok(self)
    }
}

/// Source of a trusted original that needed no new transfer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReuseSource {
    /// The caller's verified catalog/index already references this resource.
    TrustedIndex,
    /// A completion record matched the final object's metadata and `ETag`.
    CompletionRecord,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClaimOutcome {
    Reused {
        token: Option<String>,
        source: ReuseSource,
    },
    Uploaded {
        /// Final object `ETag`.
        token: String,
        /// Verified completion record that released the claim.
        completion: Claim,
        /// `ETag` of the completion record, usable for conditional cleanup.
        claim_token: String,
    },
    /// Exclusive first publication never reads or writes `claims/`.
    Exclusive { token: String },
    /// Waiting does not consume the batch; retry on a bounded backoff or a
    /// later user/sync event.
    Waiting { retry_after: Option<Duration> },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReclaimOutcome {
    Removed,
    Absent,
    Retained(ReclaimReason),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReclaimReason {
    NotPublished,
    NotComplete,
    NotOwned,
    Permission,
    Changed,
    Unsupported,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ClaimError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Protocol(#[from] crate::domain::object_store::ProtocolError),
    #[error("invalid claim timing policy")]
    InvalidPolicy,
    #[error("invalid claim operation: {0}")]
    Invalid(&'static str),
    #[error("another writer owns the exclusive first publication")]
    NotInitialOwner,
    #[error("library is in maintenance")]
    Maintenance,
    #[error("library root changed or is no longer shared")]
    RootChanged,
    #[error("resource space changed")]
    SpaceChanged,
    #[error("claim qualification was lost")]
    Lost,
    #[error("claim write result is unconfirmed")]
    Unconfirmed,
    #[error("another digest transfer is already active on this device")]
    AlreadyHolding,
    #[error("claim record does not describe this resource")]
    InvalidClaim,
}

/// Per-device claim coordinator bound to one library and writer identity.
pub struct UploadClaims<'a> {
    version: &'a dyn VersionStore,
    claims: &'a dyn ClaimStore,
    clock: &'a dyn Clock,
    library_id: Uuid,
    writer_id: Uuid,
    policy: ClaimPolicy,
}

impl<'a> UploadClaims<'a> {
    #[must_use]
    pub fn new(
        version: &'a dyn VersionStore,
        claims: &'a dyn ClaimStore,
        clock: &'a dyn Clock,
        library_id: Uuid,
        writer_id: Uuid,
    ) -> Self {
        Self {
            version,
            claims,
            clock,
            library_id,
            writer_id,
            policy: ClaimPolicy::default(),
        }
    }

    #[must_use]
    pub const fn with_policy(mut self, policy: ClaimPolicy) -> Self {
        self.policy = policy;
        self
    }

    #[must_use]
    pub const fn policy(&self) -> ClaimPolicy {
        self.policy
    }

    /// Transfer one original under the current root's protocol.
    ///
    /// # Errors
    /// Returns a claim protocol or storage error. A `Waiting` result is not an
    /// error; retry it on the suggested bounded backoff or a later sync event.
    pub fn run(
        &self,
        state: &mut TransferState,
        resource: &Resource,
        trusted: &mut dyn FnMut(&Resource) -> bool,
        transfer: &mut dyn OriginalTransfer,
    ) -> Result<ClaimOutcome, ClaimError> {
        self.policy.validate()?;
        Self::validate_resource(resource)?;
        if trusted(resource) {
            return Ok(ClaimOutcome::Reused {
                token: None,
                source: ReuseSource::TrustedIndex,
            });
        }
        let snapshot = self
            .version
            .head(None)?
            .ok_or(ClaimError::Store(StoreError::Missing))?;
        if snapshot.head.library_id != self.library_id {
            return Err(ClaimError::RootChanged);
        }
        let key = TransferKey::new(self.library_id, resource.resource_space_id, resource.digest);
        match claim_stage(&snapshot.head) {
            ClaimStage::Maintenance => Err(ClaimError::Maintenance),
            ClaimStage::ExclusiveInitial => {
                if snapshot.head.initial_publish.writer_id != self.writer_id {
                    return Err(ClaimError::NotInitialOwner);
                }
                self.run_exclusive(&snapshot, resource, transfer)
            }
            ClaimStage::Shared => {
                if snapshot.head.resource_space_id != resource.resource_space_id {
                    return Err(ClaimError::SpaceChanged);
                }
                match state.begin(key) {
                    TaskBegin::Done(outcome) => Ok(outcome),
                    TaskBegin::Running => Ok(ClaimOutcome::Waiting {
                        retry_after: Some(self.policy.wait_backoff),
                    }),
                    TaskBegin::Busy => Err(ClaimError::AlreadyHolding),
                    TaskBegin::Start(attempt_id) => {
                        let result = self.run_shared(
                            state, key, attempt_id, &snapshot, resource, trusted, transfer,
                        );
                        Self::record_result(state, key, attempt_id, result)
                    }
                }
            }
        }
    }

    /// Run a merged plan in full-digest order. Each task releases its claim or
    /// completes before the next starts, so a device holds at most one claim.
    pub fn run_batch(
        &self,
        state: &mut TransferState,
        plan: &TransferPlan,
        trusted: &mut dyn FnMut(&Resource) -> bool,
        transfer: &mut dyn OriginalTransfer,
    ) -> Vec<(Digest, Result<ClaimOutcome, ClaimError>)> {
        plan.iter()
            .map(|task| {
                let result = if plan.library_id != self.library_id
                    || task.key.library_id != self.library_id
                {
                    Err(ClaimError::RootChanged)
                } else {
                    self.run(state, &task.resource, trusted, transfer)
                };
                (task.resource.digest, result)
            })
            .collect()
    }

    /// Remove only this writer's completed claim after the resource is in the
    /// confirmed published directory and the endpoint permits claim deletion.
    /// A single conditional delete is attempted; denial or version change
    /// retains the record for explicit maintenance instead of retrying.
    ///
    /// # Errors
    /// Propagates only unexpected storage/protocol failures. Expected retention
    /// reasons are returned as [`ReclaimOutcome::Retained`].
    pub fn reclaim(
        &self,
        resource: &Resource,
        published: bool,
        writer_may_delete_claims: bool,
    ) -> Result<ReclaimOutcome, ClaimError> {
        self.policy.validate()?;
        Self::validate_resource(resource)?;
        if !published {
            return Ok(ReclaimOutcome::Retained(ReclaimReason::NotPublished));
        }
        let space = resource.resource_space_id;
        let digest = resource.digest;
        let Some(observed) = self.claims.read_claim(space, digest)? else {
            return Ok(ReclaimOutcome::Absent);
        };
        if !observed.claim.matches_resource(self.library_id, resource) {
            return Ok(ReclaimOutcome::Retained(ReclaimReason::NotOwned));
        }
        if !matches!(
            observed.claim.state,
            crate::domain::object_store::ClaimState::Complete { .. }
        ) || observed.claim.completion_etag().is_none()
        {
            return Ok(ReclaimOutcome::Retained(ReclaimReason::NotComplete));
        }
        if observed.claim.writer_id != self.writer_id {
            return Ok(ReclaimOutcome::Retained(ReclaimReason::NotOwned));
        }
        if !writer_may_delete_claims {
            return Ok(ReclaimOutcome::Retained(ReclaimReason::Permission));
        }
        match self.claims.delete_claim(space, digest, &observed.token) {
            Ok(()) | Err(StoreError::Missing) => Ok(ReclaimOutcome::Removed),
            Err(StoreError::Denied) => Ok(ReclaimOutcome::Retained(ReclaimReason::Permission)),
            Err(StoreError::Changed) => Ok(ReclaimOutcome::Retained(ReclaimReason::Changed)),
            Err(StoreError::Incompatible) => {
                Ok(ReclaimOutcome::Retained(ReclaimReason::Unsupported))
            }
            Err(
                StoreError::Unknown
                | StoreError::Unavailable
                | StoreError::Cancelled
                | StoreError::Invalid
                | StoreError::Protocol(_),
            ) => Ok(ReclaimOutcome::Retained(ReclaimReason::Unknown)),
        }
    }

    fn validate_resource(resource: &Resource) -> Result<(), ClaimError> {
        Record::Resource {
            resource: resource.clone(),
        }
        .validate()
        .map_err(ClaimError::Protocol)
    }

    fn run_exclusive(
        &self,
        snapshot: &Snapshot,
        resource: &Resource,
        transfer: &mut dyn OriginalTransfer,
    ) -> Result<ClaimOutcome, ClaimError> {
        let mut guard = UnclaimedGuard {
            version: self.version,
            root_token: snapshot.token.clone(),
            changed: false,
        };
        let result = transfer.transfer(resource, &mut guard);
        if guard.changed {
            return Err(ClaimError::RootChanged);
        }
        match result {
            Ok(UploadedOriginal::Verified { token }) => Ok(ClaimOutcome::Exclusive { token }),
            Ok(UploadedOriginal::Indexed) => Ok(ClaimOutcome::Reused {
                token: None,
                source: ReuseSource::TrustedIndex,
            }),
            Err(error) => Err(ClaimError::Store(error)),
        }
    }

    fn record_result(
        state: &mut TransferState,
        key: TransferKey,
        attempt_id: Uuid,
        result: Result<ClaimOutcome, ClaimError>,
    ) -> Result<ClaimOutcome, ClaimError> {
        match result {
            Ok(ClaimOutcome::Waiting { retry_after }) => {
                state.release_wait(key);
                Ok(ClaimOutcome::Waiting { retry_after })
            }
            Ok(outcome) => {
                state.finish(key, outcome.clone());
                Ok(outcome)
            }
            Err(error) => {
                if retryable(&error) {
                    state.release_keep_attempt(key, attempt_id);
                } else {
                    state.release_drop(key);
                }
                Err(error)
            }
        }
    }
}

const fn retryable(error: &ClaimError) -> bool {
    matches!(
        error,
        ClaimError::Unconfirmed
            | ClaimError::Store(
                StoreError::Unavailable
                    | StoreError::Unknown
                    | StoreError::Denied
                    | StoreError::Incompatible
            )
    )
}

struct UnclaimedGuard<'a> {
    version: &'a dyn VersionStore,
    root_token: String,
    changed: bool,
}

impl ClaimGuard for UnclaimedGuard<'_> {
    fn check(&mut self) -> crate::application::ports::object_store::StoreResult<()> {
        if self.changed {
            return Err(StoreError::Changed);
        }
        if self.version.head(Some(&self.root_token))?.is_none() {
            Ok(())
        } else {
            self.changed = true;
            Err(StoreError::Changed)
        }
    }
}
