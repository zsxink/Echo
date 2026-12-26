//! Secure-store repository for object-store settings, credentials and the
//! per-installation identity. Nothing in this module writes into a library.

use super::config::{CredentialScope, ObjectStoreConfig, ObjectStoreCredential};
use super::error::ObjectStoreRuntimeError;
use crate::platform::sync_security::{SecretBytes, SecretHandle, SecretStore};
use echo_core::domain::library::LibraryId;
use echo_core::LibraryRootId;
use std::sync::Arc;
use uuid::Uuid;

/// Opaque handles stored in the app-data vault. The config key is derived from
/// the local root; copying a library gives the copy a different root and thus
/// no inherited installation authority.
#[derive(Clone)]
pub struct ObjectStoreVault {
    store: Arc<dyn SecretStore>,
}

impl ObjectStoreVault {
    #[must_use]
    pub fn new(store: Arc<dyn SecretStore>) -> Self {
        Self { store }
    }

    /// Persist non-secret endpoint data and opaque credential references.
    ///
    /// # Errors
    /// Rejects invalid configuration or an unavailable secure store.
    pub fn save_config(
        &self,
        root: LibraryRootId,
        config: &ObjectStoreConfig,
    ) -> Result<(), ObjectStoreRuntimeError> {
        config.validate()?;
        let handle = config_handle(root)?;
        let bytes = serde_json::to_vec(config)
            .map_err(|_| ObjectStoreRuntimeError::Vault("config encoding".into()))?;
        self.store
            .set(&handle, &SecretBytes::new(bytes))
            .map_err(|error| vault_error(&error))
    }

    /// Load a library's configuration, or `None` when sync was never configured.
    ///
    /// # Errors
    /// Rejects corrupt configuration or an unreadable vault.
    pub fn load_config(
        &self,
        root: LibraryRootId,
    ) -> Result<Option<ObjectStoreConfig>, ObjectStoreRuntimeError> {
        let handle = config_handle(root)?;
        let Some(bytes) = self
            .store
            .get_optional(&handle)
            .map_err(|error| vault_error(&error))?
        else {
            return Ok(None);
        };
        let config: ObjectStoreConfig = serde_json::from_slice(bytes.expose())
            .map_err(|_| ObjectStoreRuntimeError::Vault("config encoding is corrupt".into()))?;
        config.validate()?;
        Ok(Some(config))
    }

    /// Remove only the configuration record; credentials remain until explicitly
    /// revoked or overwritten.
    ///
    /// # Errors
    /// Reports an unavailable vault.
    pub fn remove_config(&self, root: LibraryRootId) -> Result<(), ObjectStoreRuntimeError> {
        let handle = config_handle(root)?;
        if self
            .store
            .get_optional(&handle)
            .map_err(|error| vault_error(&error))?
            .is_some()
        {
            self.store
                .delete(&handle)
                .map_err(|error| vault_error(&error))?;
        }
        Ok(())
    }

    /// Update the durable enabled flag when a config exists.
    ///
    /// # Errors
    /// Reports vault failures or corrupt configuration.
    pub fn set_enabled(
        &self,
        root: LibraryRootId,
        enabled: bool,
    ) -> Result<Option<ObjectStoreConfig>, ObjectStoreRuntimeError> {
        let Some(mut config) = self.load_config(root)? else {
            return Ok(None);
        };
        config.enabled = enabled;
        if enabled {
            config.paused = false;
        }
        self.save_config(root, &config)?;
        Ok(Some(config))
    }

    /// Update the durable paused flag when a config exists.
    ///
    /// # Errors
    /// Reports vault failures or corrupt configuration.
    pub fn set_paused(
        &self,
        root: LibraryRootId,
        paused: bool,
    ) -> Result<Option<ObjectStoreConfig>, ObjectStoreRuntimeError> {
        let Some(mut config) = self.load_config(root)? else {
            return Ok(None);
        };
        config.paused = paused;
        self.save_config(root, &config)?;
        Ok(Some(config))
    }

    /// Store a credential under its opaque handle.
    ///
    /// # Errors
    /// Rejects encoding failures or an unavailable secure store.
    pub fn save_credential(
        &self,
        handle: &SecretHandle,
        credential: &ObjectStoreCredential,
    ) -> Result<(), ObjectStoreRuntimeError> {
        let bytes = credential.encode()?;
        self.store
            .set(handle, &bytes)
            .map_err(|error| vault_error(&error))
    }

    /// Load a credential by handle.
    ///
    /// # Errors
    /// Reports a missing, corrupt or unreadable credential without echoing it.
    pub fn load_credential(
        &self,
        handle: &SecretHandle,
    ) -> Result<ObjectStoreCredential, ObjectStoreRuntimeError> {
        let Some(bytes) = self
            .store
            .get_optional(handle)
            .map_err(|error| vault_error(&error))?
        else {
            return Err(ObjectStoreRuntimeError::Credential(
                "stored credential is missing".into(),
            ));
        };
        Ok(ObjectStoreCredential::decode(&bytes)?)
    }

    /// Load the independent maintenance authorization for explicit cleanup or
    /// repair. Normal rounds never call this method.
    ///
    /// # Errors
    /// Rejects a missing handle, a sync-scoped credential or vault failures.
    pub fn load_maintenance_credential(
        &self,
        config: &ObjectStoreConfig,
    ) -> Result<ObjectStoreCredential, ObjectStoreRuntimeError> {
        let handle = config.maintenance_credential.as_ref().ok_or_else(|| {
            ObjectStoreRuntimeError::Credential("maintenance credential is not configured".into())
        })?;
        let credential = self.load_credential(handle)?;
        if credential.scope() != CredentialScope::Maintenance {
            return Err(ObjectStoreRuntimeError::Credential(
                "maintenance authorization is required".into(),
            ));
        }
        Ok(credential)
    }

    /// Delete a stored secret if it exists.
    ///
    /// # Errors
    /// Reports an unavailable vault.
    pub fn delete_secret(&self, handle: &SecretHandle) -> Result<(), ObjectStoreRuntimeError> {
        if self
            .store
            .get_optional(handle)
            .map_err(|error| vault_error(&error))?
            .is_some()
        {
            self.store
                .delete(handle)
                .map_err(|error| vault_error(&error))?;
        }
        Ok(())
    }

    /// Whether a secret handle has a stored value. Does not decode or expose it.
    ///
    /// # Errors
    /// Reports an unavailable vault.
    pub fn has_secret(&self, handle: &SecretHandle) -> Result<bool, ObjectStoreRuntimeError> {
        Ok(self
            .store
            .get_optional(handle)
            .map_err(|error| vault_error(&error))?
            .is_some())
    }

    /// Stable opaque handle for a library's normal sync credential.
    ///
    /// # Errors
    /// Reports an invalid derived handle (never a secret value).
    pub fn sync_credential_handle(
        root: LibraryRootId,
    ) -> Result<SecretHandle, ObjectStoreRuntimeError> {
        credential_handle(root, "sync")
    }

    /// Stable opaque handle for a library's independent maintenance credential.
    ///
    /// # Errors
    /// Reports an invalid derived handle (never a secret value).
    pub fn maintenance_credential_handle(
        root: LibraryRootId,
    ) -> Result<SecretHandle, ObjectStoreRuntimeError> {
        credential_handle(root, "maintenance")
    }

    /// Load the externally retained installation identity for one local root.
    /// Missing identity means this installation cannot own a writer here.
    ///
    /// # Errors
    /// Rejects malformed stored bytes or vault failures.
    pub fn load_installation_secret(
        &self,
        root: LibraryRootId,
        local: LibraryId,
    ) -> Result<Option<Uuid>, ObjectStoreRuntimeError> {
        let handle = installation_handle(root, local)?;
        let Some(bytes) = self
            .store
            .get_optional(&handle)
            .map_err(|error| vault_error(&error))?
        else {
            return Ok(None);
        };
        decode_installation_secret(bytes.expose()).map(Some)
    }

    /// Load or create the installation identity used when first binding this
    /// local root. The secret is random, v4 and never enters the library.
    ///
    /// # Errors
    /// Rejects malformed stored bytes or vault failures.
    pub fn ensure_installation_secret(
        &self,
        root: LibraryRootId,
        local: LibraryId,
    ) -> Result<Uuid, ObjectStoreRuntimeError> {
        if let Some(secret) = self.load_installation_secret(root, local)? {
            return Ok(secret);
        }
        let secret = Uuid::new_v4();
        let handle = installation_handle(root, local)?;
        self.store
            .set(&handle, &SecretBytes::new(secret.as_bytes().to_vec()))
            .map_err(|error| vault_error(&error))?;
        Ok(secret)
    }
}

fn config_handle(root: LibraryRootId) -> Result<SecretHandle, ObjectStoreRuntimeError> {
    SecretHandle::new(format!("object-store-config-{}", root.as_uuid()))
        .map_err(|_| ObjectStoreRuntimeError::Vault("invalid config handle".into()))
}

fn credential_handle(
    root: LibraryRootId,
    kind: &str,
) -> Result<SecretHandle, ObjectStoreRuntimeError> {
    SecretHandle::new(format!("object-store-{kind}-{}", root.as_uuid()))
        .map_err(|_| ObjectStoreRuntimeError::Vault("invalid credential handle".into()))
}

fn installation_handle(
    root: LibraryRootId,
    local: LibraryId,
) -> Result<SecretHandle, ObjectStoreRuntimeError> {
    SecretHandle::new(format!(
        "object-store-install-{}-{}",
        root.as_uuid(),
        local.as_uuid()
    ))
    .map_err(|_| ObjectStoreRuntimeError::Vault("invalid installation handle".into()))
}

fn decode_installation_secret(bytes: &[u8]) -> Result<Uuid, ObjectStoreRuntimeError> {
    let raw: [u8; 16] = bytes
        .try_into()
        .map_err(|_| ObjectStoreRuntimeError::Vault("installation identity is corrupt".into()))?;
    let secret = Uuid::from_bytes(raw);
    if secret.is_nil() || secret.get_version_num() != 4 {
        return Err(ObjectStoreRuntimeError::Vault(
            "installation identity is invalid".into(),
        ));
    }
    Ok(secret)
}

fn vault_error(error: &echo_core::error::Error) -> ObjectStoreRuntimeError {
    ObjectStoreRuntimeError::Vault(error.to_string())
}
