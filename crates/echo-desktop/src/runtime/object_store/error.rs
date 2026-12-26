//! Redacted error classification for the desktop object-store runtime.

use super::config::ObjectStoreConfigError;
use echo_core::application::ports::object_store::StoreError;
use echo_core::error::Error as CoreError;

/// Stable UI-facing failure kinds. Messages never include credential bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailureKind {
    Network,
    PermissionDenied,
    Conflict,
    Incompatible,
    AuthorizationRequired,
    Invalid,
    Vault,
    Local,
    Cancelled,
    Protocol,
    Repair,
}

/// Typed, redacted failure attached to status and round summaries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectStoreFailure {
    pub kind: FailureKind,
    pub message: String,
}

impl ObjectStoreFailure {
    #[must_use]
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ObjectStoreRuntimeError {
    #[error("invalid object-store configuration: {0}")]
    Config(String),
    #[error("object-store secure store failed: {0}")]
    Vault(String),
    #[error("object-store credential is unavailable: {0}")]
    Credential(String),
    #[error("object-store transport failed: {0}")]
    Transport(String),
    #[error("library is unavailable: {0}")]
    Library(String),
    #[error("object-store binding is unavailable")]
    Unbound,
    #[error("this installation does not own the object-store writer")]
    AuthorizationRequired,
    #[error("object-store round was cancelled")]
    Cancelled,
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Core(CoreError),
}

impl ObjectStoreRuntimeError {
    /// Map an error into a redacted status failure.
    #[must_use]
    pub fn failure(&self) -> ObjectStoreFailure {
        match self {
            Self::Store(StoreError::Denied) => {
                ObjectStoreFailure::new(FailureKind::PermissionDenied, self.to_string())
            }
            Self::AuthorizationRequired | Self::Unbound => {
                ObjectStoreFailure::new(FailureKind::AuthorizationRequired, self.to_string())
            }
            Self::Store(StoreError::Cancelled) | Self::Cancelled => {
                ObjectStoreFailure::new(FailureKind::Cancelled, self.to_string())
            }
            Self::Store(StoreError::Unavailable) => {
                ObjectStoreFailure::new(FailureKind::Network, self.to_string())
            }
            Self::Store(StoreError::Changed) => {
                ObjectStoreFailure::new(FailureKind::Conflict, self.to_string())
            }
            Self::Store(StoreError::Incompatible) => {
                ObjectStoreFailure::new(FailureKind::Incompatible, self.to_string())
            }
            Self::Store(StoreError::Missing | StoreError::Invalid)
            | Self::Config(_)
            | Self::Credential(_) => {
                ObjectStoreFailure::new(FailureKind::Invalid, self.to_string())
            }
            Self::Store(StoreError::Unknown | StoreError::Protocol(_)) => {
                ObjectStoreFailure::new(FailureKind::Protocol, self.to_string())
            }
            Self::Vault(_) => ObjectStoreFailure::new(FailureKind::Vault, self.to_string()),
            Self::Transport(_) | Self::Library(_) | Self::Core(_) => {
                ObjectStoreFailure::new(FailureKind::Local, self.to_string())
            }
        }
    }
}

impl From<ObjectStoreConfigError> for ObjectStoreRuntimeError {
    fn from(error: ObjectStoreConfigError) -> Self {
        match error {
            ObjectStoreConfigError::Invalid(message) => Self::Config(message),
            ObjectStoreConfigError::Corrupt(message) => Self::Vault(message),
        }
    }
}

impl From<CoreError> for ObjectStoreRuntimeError {
    fn from(error: CoreError) -> Self {
        Self::Core(error)
    }
}
