//! Production S3 transport binding over `echo-object-store`.
//!
//! The desktop owns credential retrieval and lifecycle; the S3 adapter owns
//! signing, conditional writes, multipart probes and TLS validation. No
//! credential, endpoint URL or signed request is ever formatted into an error.

use super::config::{
    CredentialScope, ObjectStoreAddressing, ObjectStoreConfig, ObjectStoreCredential,
};
use super::error::ObjectStoreRuntimeError;
use super::transport::{ObjectStoreRoundContext, ObjectStoreSession, ObjectStoreTransport};
use echo_core::application::ports::object_store::claims::{
    ClaimGuard, LocalOriginalTransferSource, OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::{LocalOriginalSource, StoreError, StoreResult};
use echo_core::domain::library::LibraryRelativePath;
use echo_core::domain::object_store::Resource;
use echo_core::error::Error as CoreError;
use echo_core::infrastructure::filesystem::{RootRegistry, StagingManager};
use echo_core::{LibraryRootId, RelativeMediaPath};
use echo_object_store::{
    Addressing, Credentials, Endpoint, FileTransfer, S3Client, UploadCheckpointFile, UploadPolicy,
};
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::Arc;

/// Production transport backed by a root-constrained original reader and the
/// root control plane's download staging implementation.
pub struct S3Transport {
    registry: RootRegistry,
    download: Arc<dyn echo_core::application::ports::object_store::download::DownloadFiles>,
    ca_pem: Option<Vec<u8>>,
}

impl S3Transport {
    /// Assemble the transport over the shared root registry and download port.
    #[must_use]
    pub fn new(
        registry: RootRegistry,
        download: Arc<dyn echo_core::application::ports::object_store::download::DownloadFiles>,
    ) -> Self {
        Self {
            registry,
            download,
            ca_pem: None,
        }
    }

    /// Trust one private service CA while keeping chain and hostname checks.
    #[must_use]
    pub fn with_ca_pem(mut self, pem: Vec<u8>) -> Self {
        self.ca_pem = Some(pem);
        self
    }

    fn client(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        cleanup: bool,
    ) -> Result<S3Client, ObjectStoreRuntimeError> {
        let endpoint = endpoint(config)?;
        let credentials = credentials(credential, cleanup)?;
        let client = match &self.ca_pem {
            Some(pem) => S3Client::with_ca_pem(endpoint, credentials, pem),
            None => S3Client::new(endpoint, credentials),
        };
        client.map_err(transport_store_error)
    }

    fn originals(&self) -> Arc<dyn LocalOriginalSource> {
        Arc::new(RegistryOriginals {
            registry: self.registry.clone(),
        })
    }

    fn uploads(&self, client: S3Client) -> Arc<dyn LocalOriginalTransferSource> {
        Arc::new(S3UploadSource {
            client,
            registry: self.registry.clone(),
        })
    }

    fn session(&self, client: S3Client, include_local: bool) -> ObjectStoreSession {
        let version: Arc<dyn echo_core::application::ports::object_store::VersionStore> =
            Arc::new(client.clone());
        let content: Arc<dyn echo_core::application::ports::object_store::ContentStore> =
            Arc::new(client.clone());
        let claims: Arc<dyn echo_core::application::ports::object_store::claims::ClaimStore> =
            Arc::new(client.clone());
        let upload = include_local.then(|| self.uploads(client));
        ObjectStoreSession {
            version,
            content: Some(content),
            originals: include_local.then(|| self.originals()),
            download: include_local.then(|| Arc::clone(&self.download)),
            // Maintenance/cleanup requires its own scoped session; a normal
            // sync or repair session never exposes the maintenance port.
            maintenance: None,
            claims: Some(claims),
            upload,
        }
    }

    fn maintenance_session(client: S3Client) -> ObjectStoreSession {
        let version: Arc<dyn echo_core::application::ports::object_store::VersionStore> =
            Arc::new(client.clone());
        let maintenance: Arc<
            dyn echo_core::application::ports::object_store::maintenance::MaintenanceStore,
        > = Arc::new(client);
        ObjectStoreSession {
            version,
            content: None,
            originals: None,
            download: None,
            maintenance: Some(maintenance),
            claims: None,
            upload: None,
        }
    }

    #[allow(clippy::too_many_arguments)] // Explicit transport capability flags are part of the binding.
    fn connect_with(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
        scope: CredentialScope,
        verify: bool,
        cleanup: bool,
        maintenance_only: bool,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        context.check()?;
        let credential_scope = credential.scope();
        if credential_scope != scope {
            return Err(ObjectStoreRuntimeError::AuthorizationRequired);
        }
        let mut client = self.client(config, credential, cleanup)?;
        if verify {
            client.verify_conditions().map_err(transport_store_error)?;
            if scope == CredentialScope::Sync {
                // Large originals use multipart completion; verify its
                // conditional semantics before exposing a write session.
                client
                    .verify_multipart_conditions()
                    .map_err(transport_store_error)?;
            }
        }
        let session = if maintenance_only {
            Self::maintenance_session(client)
        } else {
            self.session(client, true)
        };
        context.check()?;
        Ok(session)
    }
}

impl ObjectStoreTransport for S3Transport {
    fn connect(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        if credential.permits_cleanup() {
            return Err(ObjectStoreRuntimeError::AuthorizationRequired);
        }
        self.connect_with(
            config,
            credential,
            context,
            CredentialScope::Sync,
            true,
            false,
            false,
        )
    }

    fn connect_read_only(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        if credential.permits_cleanup() {
            return Err(ObjectStoreRuntimeError::AuthorizationRequired);
        }
        self.connect_with(
            config,
            credential,
            context,
            CredentialScope::Sync,
            false,
            false,
            false,
        )
    }

    fn connect_repair(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        // Repair never receives cleanup/delete authority, even when the
        // operator configured a maintenance credential. The client is built
        // with the ordinary (non-cleanup) authorization matrix.
        self.connect_with(
            config,
            credential,
            context,
            CredentialScope::Sync,
            true,
            false,
            false,
        )
    }

    fn connect_repair_read_only(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect_with(
            config,
            credential,
            context,
            CredentialScope::Sync,
            false,
            false,
            false,
        )
    }

    fn connect_maintenance_read_only(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect_with(
            config,
            credential,
            context,
            CredentialScope::Maintenance,
            false,
            true,
            true,
        )
    }

    fn connect_maintenance(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect_with(
            config,
            credential,
            context,
            CredentialScope::Maintenance,
            true,
            true,
            true,
        )
    }
}

fn endpoint(config: &ObjectStoreConfig) -> Result<Endpoint, ObjectStoreRuntimeError> {
    let addressing = match config.endpoint.addressing {
        ObjectStoreAddressing::Path => Addressing::Path,
        ObjectStoreAddressing::VirtualHosted => Addressing::VirtualHost,
    };
    Endpoint::new(
        &config.endpoint.origin,
        &config.endpoint.region,
        &config.endpoint.bucket,
        &config.endpoint.prefix,
        addressing,
    )
    .map_err(|_| ObjectStoreRuntimeError::Config("object store endpoint is invalid".into()))
}

fn credentials(
    credential: &ObjectStoreCredential,
    cleanup: bool,
) -> Result<Credentials, ObjectStoreRuntimeError> {
    let built = if cleanup {
        Credentials::for_cleanup(credential.access_key_id(), credential.secret_access_key())
    } else {
        Credentials::new(credential.access_key_id(), credential.secret_access_key())
    };
    built.map_err(|_| ObjectStoreRuntimeError::Credential("stored credential is invalid".into()))
}

const fn transport_store_error(error: StoreError) -> ObjectStoreRuntimeError {
    ObjectStoreRuntimeError::Store(error)
}

/// Read originals through the root registry without exposing absolute paths
/// in any error surfaced to Core, UI or logs.
pub struct RegistryOriginals {
    registry: RootRegistry,
}

impl LocalOriginalSource for RegistryOriginals {
    fn open(
        &self,
        root: LibraryRootId,
        path: &LibraryRelativePath,
    ) -> Result<Option<Box<dyn Read + Send>>, CoreError> {
        let relative = RelativeMediaPath::new(path.as_str()).map_err(|_| {
            CoreError::unavailable("local original", "local original is unavailable")
        })?;
        let resolved = match self.registry.resolve_relative(root, &relative) {
            Ok(resolved) => resolved,
            // `resolve_relative` reports a missing destination as an
            // invariant because it expects creation paths to exist later.
            Err(CoreError::InvariantViolation { .. }) => return Ok(None),
            Err(_) => {
                return Err(CoreError::unavailable(
                    "local original",
                    "local original is unavailable",
                ))
            }
        };
        match std::fs::File::open(&resolved) {
            Ok(file) => Ok(Some(Box::new(file))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(CoreError::unavailable(
                "local original",
                "local original is unavailable",
            )),
        }
    }
}

/// Opens guarded file-backed transfers rooted at library-relative originals.
/// Checkpoints stay under the root's private `echo/tmp` staging directory.
struct S3UploadSource {
    client: S3Client,
    registry: RootRegistry,
}

impl LocalOriginalTransferSource for S3UploadSource {
    fn open(
        &self,
        root: LibraryRootId,
        path: &LibraryRelativePath,
        resource: &Resource,
    ) -> StoreResult<Box<dyn OriginalTransfer>> {
        let relative = RelativeMediaPath::new(path.as_str()).map_err(|_| StoreError::Invalid)?;
        let resolved = match self.registry.resolve_relative(root, &relative) {
            Ok(resolved) => resolved,
            Err(CoreError::InvariantViolation { .. }) => return Err(StoreError::Missing),
            Err(_) => return Err(StoreError::Unavailable),
        };
        if !std::fs::symlink_metadata(&resolved).is_ok_and(|meta| meta.file_type().is_file()) {
            return Err(StoreError::Missing);
        }
        let staging = StagingManager::new(self.registry.clone())
            .ensure_dir(root)
            .map_err(|error| {
                if error.code() == "permission" {
                    StoreError::Denied
                } else {
                    StoreError::Unavailable
                }
            })?;
        let checkpoint = staging.join(format!(
            "upload-{}-{}.json",
            resource.resource_space_id, resource.digest
        ));
        Ok(Box::new(S3FileTransfer {
            client: self.client.clone(),
            path: resolved,
            checkpoint,
        }))
    }
}

struct S3FileTransfer {
    client: S3Client,
    path: PathBuf,
    checkpoint: PathBuf,
}

impl OriginalTransfer for S3FileTransfer {
    fn transfer(
        &mut self,
        resource: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal> {
        let mut control = UploadCheckpointFile::new(self.checkpoint.clone());
        let mut transfer = FileTransfer::new(&self.client, &self.path, &mut control)
            .with_policy(UploadPolicy::default());
        transfer.transfer(resource, guard)
    }
}
