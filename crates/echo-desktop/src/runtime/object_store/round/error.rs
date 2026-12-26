//! Round-level error normalization into redacted round outcomes.

use super::super::error::{FailureKind, ObjectStoreFailure};
use super::super::fence::RoundFence;
use super::super::status::RoundOutcome;
use echo_core::application::object_store::claims::ClaimError;
use echo_core::application::object_store::incremental::{Error as IncrementalError, ImportError};
use echo_core::application::object_store::join::JoinError;
use echo_core::application::object_store::publication::PublishError;
use echo_core::application::object_store::receive;
use echo_core::application::ports::object_store::StoreError;
use echo_core::domain::object_store::ProtocolError;
use echo_core::error::Error as CoreError;

/// Any failure raised while a full or legacy round executes.
pub(super) enum FlowError {
    Incremental(IncrementalError),
    Import(ImportError),
    Join(JoinError),
    Claim(ClaimError),
    Receive(receive::Error),
    Store(StoreError),
    Protocol(ProtocolError),
    Core(CoreError),
    Failed(ObjectStoreFailure),
}

impl FlowError {
    pub(super) fn outcome(&self, fence: &RoundFence) -> RoundOutcome {
        if fence.cancelled() {
            return RoundOutcome::Stale;
        }
        match self {
            Self::Incremental(error) => incremental_outcome(error, fence),
            Self::Import(error) => import_outcome(error, fence),
            Self::Join(error) => join_outcome(error, fence),
            Self::Claim(error) => claim_outcome(*error),
            Self::Receive(error) => receive_outcome(error, fence),
            Self::Store(error) => store_outcome(*error),
            Self::Protocol(error) => protocol_outcome(*error),
            Self::Core(error) => local_outcome(error),
            Self::Failed(failure) => RoundOutcome::Failed(failure.clone()),
        }
    }
}

impl From<IncrementalError> for FlowError {
    fn from(error: IncrementalError) -> Self {
        Self::Incremental(error)
    }
}

impl From<ImportError> for FlowError {
    fn from(error: ImportError) -> Self {
        Self::Import(error)
    }
}

impl From<JoinError> for FlowError {
    fn from(error: JoinError) -> Self {
        Self::Join(error)
    }
}

impl From<ClaimError> for FlowError {
    fn from(error: ClaimError) -> Self {
        Self::Claim(error)
    }
}

impl From<receive::Error> for FlowError {
    fn from(error: receive::Error) -> Self {
        Self::Receive(error)
    }
}

impl From<StoreError> for FlowError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<ProtocolError> for FlowError {
    fn from(error: ProtocolError) -> Self {
        Self::Protocol(error)
    }
}

impl From<CoreError> for FlowError {
    fn from(error: CoreError) -> Self {
        Self::Core(error)
    }
}

pub(super) fn incremental_outcome(error: &IncrementalError, fence: &RoundFence) -> RoundOutcome {
    if fence.cancelled() {
        return RoundOutcome::Stale;
    }
    match error {
        IncrementalError::Store(store) | IncrementalError::Publish(PublishError::Store(store)) => {
            store_outcome(*store)
        }
        IncrementalError::Publish(PublishError::Conflict(_))
        | IncrementalError::Review(_)
        | IncrementalError::DeletionChanged(_) => RoundOutcome::Conflict,
        IncrementalError::ArtistRepair { .. } | IncrementalError::Pending => RoundOutcome::Pending,
        IncrementalError::Protocol(error)
        | IncrementalError::Publish(PublishError::Protocol(error)) => protocol_outcome(*error),
        IncrementalError::Local(error)
        | IncrementalError::Publish(PublishError::Persist(error)) => local_outcome(error),
    }
}

pub(super) fn import_outcome(error: &ImportError, fence: &RoundFence) -> RoundOutcome {
    if fence.cancelled() {
        return RoundOutcome::Stale;
    }
    match error {
        ImportError::Incremental(error) => incremental_outcome(error, fence),
        ImportError::Claim(error) => claim_outcome(*error),
        ImportError::Store(error) => store_outcome(*error),
        ImportError::Protocol(error) => protocol_outcome(*error),
        ImportError::Core(error) => local_outcome(error),
        ImportError::NotShared => RoundOutcome::Pending,
        ImportError::Writer => RoundOutcome::AuthorizationRequired,
    }
}

pub(super) fn join_outcome(error: &JoinError, fence: &RoundFence) -> RoundOutcome {
    if fence.cancelled() {
        return RoundOutcome::Stale;
    }
    match error {
        JoinError::ReviewRequired | JoinError::Stale(_) => RoundOutcome::Conflict,
        JoinError::InitialIncomplete
        | JoinError::NotInitialOwner
        | JoinError::UnconfirmedBatch
        | JoinError::InsufficientSpace { .. }
        | JoinError::SourceUnavailable(_)
        | JoinError::SourceChanged(_) => RoundOutcome::Pending,
        JoinError::Receive(error) => receive_outcome(error, fence),
        JoinError::Store(error) => store_outcome(*error),
        JoinError::Protocol(error) => protocol_outcome(*error),
        JoinError::Core(error) => local_outcome(error),
        JoinError::Invalid(message) => {
            RoundOutcome::Failed(ObjectStoreFailure::new(FailureKind::Local, message.clone()))
        }
    }
}

pub(super) fn receive_outcome(error: &receive::Error, fence: &RoundFence) -> RoundOutcome {
    if fence.cancelled() {
        return RoundOutcome::Stale;
    }
    match error {
        receive::Error::Local(error) => local_outcome(error),
        receive::Error::Store(error) => store_outcome(*error),
        receive::Error::Full => RoundOutcome::Pending,
    }
}

fn claim_outcome(error: ClaimError) -> RoundOutcome {
    match error {
        ClaimError::Store(error) => store_outcome(error),
        ClaimError::Protocol(error) => protocol_outcome(error),
        ClaimError::Maintenance => RoundOutcome::Maintenance,
        ClaimError::SpaceChanged => RoundOutcome::Conflict,
        ClaimError::NotInitialOwner
        | ClaimError::RootChanged
        | ClaimError::Lost
        | ClaimError::Unconfirmed
        | ClaimError::AlreadyHolding => RoundOutcome::Pending,
        ClaimError::InvalidPolicy | ClaimError::Invalid(_) | ClaimError::InvalidClaim => {
            RoundOutcome::Failed(ObjectStoreFailure::new(
                FailureKind::Protocol,
                error.to_string(),
            ))
        }
    }
}

pub(super) fn store_outcome(error: StoreError) -> RoundOutcome {
    match error {
        StoreError::Denied => RoundOutcome::AuthorizationRequired,
        StoreError::Cancelled => RoundOutcome::Cancelled,
        StoreError::Changed => RoundOutcome::Conflict,
        StoreError::Missing => RoundOutcome::Pending,
        other => RoundOutcome::Failed(ObjectStoreFailure::new(
            failure_kind(other),
            other.to_string(),
        )),
    }
}

const fn failure_kind(error: StoreError) -> FailureKind {
    match error {
        StoreError::Unavailable => FailureKind::Network,
        StoreError::Incompatible => FailureKind::Incompatible,
        StoreError::Unknown | StoreError::Protocol(_) => FailureKind::Protocol,
        StoreError::Invalid | StoreError::Missing => FailureKind::Invalid,
        StoreError::Denied => FailureKind::PermissionDenied,
        StoreError::Changed => FailureKind::Conflict,
        StoreError::Cancelled => FailureKind::Cancelled,
    }
}

pub(super) fn protocol_outcome(error: ProtocolError) -> RoundOutcome {
    match error {
        ProtocolError::Identity => RoundOutcome::AuthorizationRequired,
        other => RoundOutcome::Failed(ObjectStoreFailure::new(
            FailureKind::Protocol,
            other.to_string(),
        )),
    }
}

pub(super) fn local_outcome(error: &CoreError) -> RoundOutcome {
    match error.code() {
        "conflict" => RoundOutcome::Conflict,
        "permission" => RoundOutcome::AuthorizationRequired,
        "cancelled" => RoundOutcome::Cancelled,
        _ => RoundOutcome::Failed(ObjectStoreFailure::new(
            FailureKind::Local,
            error.to_string(),
        )),
    }
}

pub(super) fn recover_outcome(error: &CoreError) -> RoundOutcome {
    let text = error.to_string();
    if error.code() == "conflict" && (text.contains("installation") || text.contains("identity")) {
        RoundOutcome::AuthorizationRequired
    } else {
        local_outcome(error)
    }
}
