//! First-publication, empty-restore, existing-library merge and full-check
//! orchestration. Domain identity and publication rules stay in their modules;
//! this layer fixes one local/remote comparison and applies only confirmed work.
mod compare;
mod execute;
mod initial;
mod manifest;
mod remote;
mod support;
mod verify;

pub use compare::{
    Amount, DownloadItem, JoinConflict, JoinOptions, JoinPending, JoinPreview, LinkItem,
    Provenance, UploadItem,
};
pub use execute::{Join, JoinOutcome, MissingOriginal};
pub use initial::{
    Initial, InitialBatchOutcome, InitialDependency, InitialStatus, ScopeChange, ScopePreview,
};
pub use manifest::{active_scope, EvidenceState, LocalManifest, LocalSong};
pub(crate) use support::lyrics_text;
pub use support::{
    audio_mime, free_local_id, media_path_for_remote, path_identity, safe_local_path,
};
pub use verify::{
    FullCheckReport, LocalOriginalState, MissingLocalOriginal, RemoteOriginalState, RepairAction,
    RepairInspection,
};

use crate::application::object_store::receive;
use crate::application::ports::object_store::StoreError;
use crate::domain::object_store::ProtocolError;
use crate::error::Error;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Eq, PartialEq, thiserror::Error)]
pub enum StaleReason {
    #[error("local directory changed")]
    Local,
    #[error("remote root changed")]
    Remote,
    #[error("verified local evidence changed")]
    Evidence,
    #[error("available capacity changed")]
    Capacity,
    #[error("comparison result changed")]
    Plan,
}

#[derive(Debug, thiserror::Error)]
pub enum JoinError {
    #[error("merge preview requires an explicit decision")]
    ReviewRequired,
    #[error("first publication is not complete")]
    InitialIncomplete,
    #[error("preview is stale: {0}")]
    Stale(StaleReason),
    #[error("not enough local space: need {required} bytes, have {available}")]
    InsufficientSpace { required: u64, available: u64 },
    #[error("this device does not hold the first-publication writer")]
    NotInitialOwner,
    #[error("a first-publication batch is still unconfirmed")]
    UnconfirmedBatch,
    #[error("local original is unavailable: {0}")]
    SourceUnavailable(Uuid),
    #[error("local original changed during transfer: {0}")]
    SourceChanged(Uuid),
    #[error(transparent)]
    Receive(#[from] receive::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error(transparent)]
    Core(#[from] Error),
    #[error("invalid join state: {0}")]
    Invalid(String),
}
