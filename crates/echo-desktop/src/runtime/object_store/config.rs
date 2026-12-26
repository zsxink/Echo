//! Typed object-store configuration and redacted credential values.
//!
//! Configuration stores only endpoint data and opaque secure-store handles.
//! Credential bytes are encoded solely for the secure-store adapter.

use crate::platform::sync_security::{SecretBytes, SecretHandle};
use serde::{Deserialize, Serialize};
use std::fmt;
use zeroize::Zeroize;

/// How the S3 adapter addresses the configured bucket.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStoreAddressing {
    Path,
    VirtualHosted,
}

/// Non-secret endpoint description. Capability/TLS verification belongs to
/// the transport adapter before the first round is allowed to write.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectStoreEndpoint {
    pub origin: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub addressing: ObjectStoreAddressing,
}

impl ObjectStoreEndpoint {
    /// Build a typed endpoint description.
    #[must_use]
    pub fn new(
        origin: impl Into<String>,
        region: impl Into<String>,
        bucket: impl Into<String>,
        prefix: impl Into<String>,
        addressing: ObjectStoreAddressing,
    ) -> Self {
        Self {
            origin: origin.into(),
            region: region.into(),
            bucket: bucket.into(),
            prefix: prefix.into(),
            addressing,
        }
    }

    fn validate(&self) -> Result<(), ObjectStoreConfigError> {
        for (field, value) in [
            ("origin", &self.origin),
            ("region", &self.region),
            ("bucket", &self.bucket),
            ("prefix", &self.prefix),
        ] {
            if value.is_empty()
                || value.len() > 512
                || value.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err(ObjectStoreConfigError::Invalid(format!(
                    "endpoint {field} is invalid"
                )));
            }
        }
        if self.prefix.starts_with('/')
            || self.prefix.ends_with('/')
            || self
                .prefix
                .split('/')
                .any(|part| part == ".." || part == ".")
        {
            return Err(ObjectStoreConfigError::Invalid(
                "endpoint prefix is invalid".into(),
            ));
        }
        if !self.origin.starts_with("https://") && !self.origin.starts_with("http://") {
            return Err(ObjectStoreConfigError::Invalid(
                "endpoint origin must be an HTTP(S) URL".into(),
            ));
        }
        Ok(())
    }
}

/// Persisted per-library object-store settings. No credential bytes live here.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectStoreConfig {
    pub endpoint: ObjectStoreEndpoint,
    pub sync_credential: SecretHandle,
    pub maintenance_credential: Option<SecretHandle>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub paused: bool,
}

impl ObjectStoreConfig {
    /// Create a disabled configuration. Enable it explicitly or through the
    /// lifecycle `Enabled` event.
    #[must_use]
    pub const fn new(
        endpoint: ObjectStoreEndpoint,
        sync_credential: SecretHandle,
        maintenance_credential: Option<SecretHandle>,
    ) -> Self {
        Self {
            endpoint,
            sync_credential,
            maintenance_credential,
            enabled: false,
            paused: false,
        }
    }

    #[must_use]
    pub const fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    #[must_use]
    pub const fn with_paused(mut self, paused: bool) -> Self {
        self.paused = paused;
        self
    }

    /// Validate non-secret references and endpoint shape.
    ///
    /// # Errors
    /// Rejects empty/unsafe endpoint fields or a shared cleanup handle.
    pub fn validate(&self) -> Result<(), ObjectStoreConfigError> {
        self.endpoint.validate()?;
        validate_handle(&self.sync_credential)?;
        if let Some(handle) = &self.maintenance_credential {
            validate_handle(handle)?;
        }
        if self.maintenance_credential.as_ref() == Some(&self.sync_credential) {
            return Err(ObjectStoreConfigError::Invalid(
                "maintenance cleanup requires a distinct credential".into(),
            ));
        }
        Ok(())
    }
}

fn validate_handle(handle: &SecretHandle) -> Result<(), ObjectStoreConfigError> {
    // Deserialization bypasses `SecretHandle::new`; re-check stored references
    // before they are used as vault file names.
    SecretHandle::new(handle.as_str())
        .map(|_| ())
        .map_err(|_| ObjectStoreConfigError::Invalid("credential handle is invalid".into()))
}

/// What a stored credential is authorized to do. Normal rounds only ever
/// receive [`CredentialScope::Sync`]; cleanup is a separate authorization.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialScope {
    Sync,
    Maintenance,
}

impl CredentialScope {
    /// Whether this credential may perform explicit maintenance deletes.
    #[must_use]
    pub const fn permits_cleanup(self) -> bool {
        matches!(self, Self::Maintenance)
    }
}

/// One access-key credential. Formatting is intentionally redacted and the
/// strings are zeroized on drop. Only transport adapters should read them.
#[derive(Clone, Eq, PartialEq)]
pub struct ObjectStoreCredential {
    access_key_id: String,
    secret_access_key: String,
    scope: CredentialScope,
}

impl ObjectStoreCredential {
    /// Construct a validated credential.
    ///
    /// # Errors
    /// Rejects empty identifiers or secret values.
    pub fn new(
        access_key_id: impl Into<String>,
        secret_access_key: impl Into<String>,
        scope: CredentialScope,
    ) -> Result<Self, ObjectStoreConfigError> {
        let access_key_id = access_key_id.into();
        let secret_access_key = secret_access_key.into();
        if access_key_id.is_empty()
            || access_key_id.len() > 1024
            || secret_access_key.is_empty()
            || secret_access_key.len() > 4096
        {
            return Err(ObjectStoreConfigError::Invalid(
                "credential value is invalid".into(),
            ));
        }
        Ok(Self {
            access_key_id,
            secret_access_key,
            scope,
        })
    }

    #[must_use]
    pub fn access_key_id(&self) -> &str {
        &self.access_key_id
    }

    /// Borrow the secret for the immediate signing operation. Never format it.
    #[must_use]
    pub fn secret_access_key(&self) -> &str {
        &self.secret_access_key
    }

    #[must_use]
    pub const fn scope(&self) -> CredentialScope {
        self.scope
    }

    #[must_use]
    pub const fn permits_cleanup(&self) -> bool {
        self.scope.permits_cleanup()
    }

    /// Encode for the secure-store adapter. The returned bytes are zeroized on
    /// drop and must never be written to a library or ordinary config file.
    ///
    /// # Errors
    /// Returns a generic encoding error without echoing credential bytes.
    pub fn encode(&self) -> Result<SecretBytes, ObjectStoreConfigError> {
        #[derive(Serialize)]
        struct Wire<'a> {
            access_key_id: &'a str,
            secret_access_key: &'a str,
            scope: CredentialScope,
        }
        let wire = Wire {
            access_key_id: &self.access_key_id,
            secret_access_key: &self.secret_access_key,
            scope: self.scope,
        };
        serde_json::to_vec(&wire)
            .map(SecretBytes::new)
            .map_err(|_| ObjectStoreConfigError::Corrupt("credential encoding".into()))
    }

    /// Decode one secure-store value.
    ///
    /// # Errors
    /// Returns a generic corruption error without echoing stored bytes.
    pub fn decode(bytes: &SecretBytes) -> Result<Self, ObjectStoreConfigError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            access_key_id: String,
            secret_access_key: String,
            scope: CredentialScope,
        }
        impl Drop for Wire {
            fn drop(&mut self) {
                self.access_key_id.zeroize();
                self.secret_access_key.zeroize();
            }
        }
        let mut wire: Wire = serde_json::from_slice(bytes.expose())
            .map_err(|_| ObjectStoreConfigError::Corrupt("credential encoding".into()))?;
        let access_key_id = std::mem::take(&mut wire.access_key_id);
        let secret_access_key = std::mem::take(&mut wire.secret_access_key);
        Self::new(access_key_id, secret_access_key, wire.scope)
    }
}

impl fmt::Debug for ObjectStoreCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ObjectStoreCredential")
            .field("access_key_id", &"[REDACTED]")
            .field("secret_access_key", &"[REDACTED]")
            .field("scope", &self.scope)
            .finish()
    }
}

impl Drop for ObjectStoreCredential {
    fn drop(&mut self) {
        self.access_key_id.zeroize();
        self.secret_access_key.zeroize();
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ObjectStoreConfigError {
    #[error("invalid object-store configuration: {0}")]
    Invalid(String),
    #[error("object-store secure-store value is corrupt: {0}")]
    Corrupt(String),
}
