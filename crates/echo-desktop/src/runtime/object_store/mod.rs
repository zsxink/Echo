//! Desktop object-store runtime assembly: secure-store configuration,
//! event-triggered single-flight rounds, bounded stop/unbind and binding
//! isolation. Network and business rules stay behind Core/transport ports.

pub mod backend;
mod binding;
pub mod config;
mod control;
mod core_backend;
mod dispatch;
pub mod error;
mod evidence;
mod fence;
pub mod presentation;
mod round;
mod runtime;
mod s3_transport;
pub mod service;
mod state;
pub mod status;
pub mod transport;
pub mod vault;

pub use backend::{
    ipc_error, ObjectStoreBackendCommand, ObjectStoreBackendResponse, ObjectStoreSyncBackend,
    ObjectStoreSyncContext, ObjectStoreSyncError, UnsupportedBackend, UNSUPPORTED_REASON,
};

pub use core_backend::{capabilities_for, capabilities_for_root, CoreBackend};

pub use config::{
    CredentialScope, ObjectStoreAddressing, ObjectStoreConfig, ObjectStoreConfigError,
    ObjectStoreCredential, ObjectStoreEndpoint,
};
pub use error::{FailureKind, ObjectStoreFailure, ObjectStoreRuntimeError};
pub use runtime::{
    ObjectStoreRuntime, ObjectStoreRuntimeDeps, ObjectStoreRuntimeOptions, DEFAULT_SEND_TIMEOUT,
};
pub use s3_transport::S3Transport;
pub use service::ObjectStoreSyncService;
pub use status::{
    EventOutcome, FlushOutcome, IgnoreReason, ObjectStoreEvent, ObjectStorePhase,
    ObjectStoreStatus, RoundId, RoundOutcome, RoundSummary, RoundTrigger, StatusObserver,
    StopOutcome, UnbindOutcome, WaitOutcome,
};

pub use transport::{
    ObjectStoreRoundContext, ObjectStoreSession, ObjectStoreTransport, UnavailableTransport,
};
pub use vault::ObjectStoreVault;
