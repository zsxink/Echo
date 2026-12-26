//! Conditional original uploads. The caller owns transfer scheduling, claims
//! and private checkpoint storage. No directory lock is held across a request.
mod checkpoint;
mod parts;
mod source;

pub use checkpoint::UploadCheckpointFile;

use self::source::{Evidence, Source};
use crate::{etag, valid_token, S3Client};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::application::read_accounting::ReadStage;
use echo_core::domain::object_store::{Digest, Resource};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;
use uuid::Uuid;

const MIB: usize = 1024 * 1024;
const MAX_BUFFER: usize = 16 * MIB;
const MAX_PARTS: usize = 10_000;
const CHECKPOINT_VERSION: u32 = 1;

/// The PUT threshold and part size are independent. Reserve at least half
/// of the 32 MiB budget for metadata, request overhead and other buffers.
#[derive(Clone, Copy, Debug)]
pub struct UploadPolicy {
    pub single_put_limit: u64,
    pub part_size: usize,
}

impl Default for UploadPolicy {
    fn default() -> Self {
        Self {
            single_put_limit: 8 * MIB as u64,
            part_size: 8 * MIB,
        }
    }
}

impl UploadPolicy {
    pub(super) fn multipart(self, length: u64) -> StoreResult<bool> {
        if length == 0 || !(5 * MIB..=MAX_BUFFER).contains(&self.part_size) {
            return Err(StoreError::Invalid);
        }
        if length.div_ceil(self.part_size as u64) > MAX_PARTS as u64 {
            return Err(StoreError::Incompatible);
        }
        Ok(length > self.single_put_limit.min(MAX_BUFFER as u64))
    }
}

/// A private, replaceable record for one local transfer. Never embed this
/// value in a library record, log entry or remote object.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadCheckpoint {
    format_version: u32,
    resource_space_id: Uuid,
    digest: Digest,
    byte_len: u64,
    binding: Digest,
    upload_id: String,
    source: Evidence,
    part_size: usize,
    parts: Vec<Receipt>,
    // Written before PUT. A lost reply permits overwriting only this part
    // number, never adopting an unconfirmed server receipt.
    in_flight: Option<Digest>,
}

impl UploadCheckpoint {
    // The checkpoint must describe one concrete resource and a bounded part
    // plan before any byte or server receipt is trusted.
    pub(super) fn shape_valid(&self) -> bool {
        if self.format_version != CHECKPOINT_VERSION
            || self.resource_space_id.is_nil()
            || self.byte_len == 0
            || !(5 * MIB..=MAX_BUFFER).contains(&self.part_size)
            || !(1..=2048).contains(&self.upload_id.len())
            || !self.source.matches_length(self.byte_len)
            || self.parts.len() > MAX_PARTS
            || !self.parts.iter().all(|part| valid_token(&part.tag))
        {
            return false;
        }
        let expected = self.byte_len.div_ceil(self.part_size as u64);
        expected <= MAX_PARTS as u64
            && u64::try_from(self.parts.len()).is_ok_and(|count| {
                count <= expected && self.in_flight.is_none_or(|_| count < expected)
            })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    digest: Digest,
    tag: String,
}

/// Published index hits carry no new file `ETag`. Only a verified upload or
/// readback can supply the token for a fresh completion record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UploadOutcome {
    Indexed,
    Verified { token: String },
}

/// Bound to a single local device, resource and upload attempt. An exclusive
/// publisher can check cancellation here without accessing ordinary claims.
pub trait UploadControl {
    /// An unaffected record from the current verified catalog, if available.
    fn trusted_resource(&self) -> Option<&Resource> {
        None
    }
    /// Check cancellation, current authority and resource space.
    ///
    /// # Errors
    /// Cancelled or Changed discards our own upload. Denied preserves the
    /// checkpoint and stops all network requests until access is restored.
    fn check(&mut self) -> StoreResult<()>;
    /// Verify or renew authority immediately before a single PUT or new part.
    ///
    /// # Errors
    /// Rejects lost authority before the conditional object write is sent.
    fn before_write(&mut self) -> StoreResult<()> {
        self.check()
    }
    /// Verify or renew authority immediately before conditional completion.
    ///
    /// # Errors
    /// Rejects lost authority before the final object can be published.
    fn before_complete(&mut self) -> StoreResult<()> {
        self.check()
    }
    /// Load only this attempt's local checkpoint, never a peer's upload ID.
    ///
    /// # Errors
    /// Report unavailable or invalid private storage.
    fn load(&mut self) -> StoreResult<Option<UploadCheckpoint>>;
    /// Replace atomically, or remove after completion or confirmed abortion.
    ///
    /// # Errors
    /// Report any failure to durably replace or remove the checkpoint.
    fn replace(&mut self, checkpoint: Option<&UploadCheckpoint>) -> StoreResult<()>;
}

struct Session<'a> {
    client: &'a S3Client,
    resource: &'a Resource,
    key: String,
    control: &'a mut dyn UploadControl,
    pending: Option<UploadCheckpoint>,
}

impl S3Client {
    /// Upload a local original whose digest and expected size are already
    /// known. Trusted catalog hits should bypass the transfer entirely.
    ///
    /// # Errors
    /// Returns Changed on invalidated source evidence, Invalid for corrupt
    /// remote data, and Incompatible if conditional completion is unverified.
    /// Transient transport errors leave a resumable checkpoint.
    pub fn upload_file(
        &self,
        resource: &Resource,
        path: &Path,
        policy: UploadPolicy,
        control: &mut dyn UploadControl,
    ) -> StoreResult<UploadOutcome> {
        self.require_verified()?;
        if resource.resource_space_id.is_nil() || resource.byte_len == 0 {
            return Err(StoreError::Invalid);
        }
        let pending = control.load()?;
        let mut session = Session {
            client: self,
            resource,
            key: resource.key(),
            control,
            pending,
        };
        session.validate_binding()?;
        let result = session.run(path, policy);
        if !matches!(
            result,
            Err(StoreError::Unknown
                | StoreError::Unavailable
                | StoreError::Denied
                | StoreError::Incompatible)
        ) {
            session.discard()?;
        }
        result
    }

    /// Explicitly expire this attempt without reading or requiring the source.
    ///
    /// # Errors
    /// A failed abort leaves the checkpoint available for later cleanup.
    pub fn abort_file_upload(
        &self,
        resource: &Resource,
        control: &mut dyn UploadControl,
    ) -> StoreResult<()> {
        let pending = control.load()?;
        let mut session = Session {
            client: self,
            resource,
            key: resource.key(),
            control,
            pending,
        };
        session.validate_binding()?;
        session.discard()
    }
}

impl Session<'_> {
    // Bind the opaque ID to the exact bucket, prefix and target. A misplaced
    // checkpoint must never cause an abort against an unrelated endpoint.
    fn binding(&self, id: &str) -> StoreResult<Digest> {
        let url = self.client.endpoint.url(&self.key, &[("uploadId", id)])?;
        Ok(Digest::of(url.as_str().as_bytes()))
    }

    fn validate_binding(&self) -> StoreResult<()> {
        if let Some(saved) = &self.pending {
            if !saved.shape_valid()
                || saved.resource_space_id != self.resource.resource_space_id
                || saved.digest != self.resource.digest
                || saved.byte_len != self.resource.byte_len
                || saved.binding != self.binding(&saved.upload_id)?
            {
                return Err(StoreError::Invalid);
            }
        }
        Ok(())
    }

    fn discard(&mut self) -> StoreResult<()> {
        if let Some(saved) = &self.pending {
            self.client.abort_upload(&self.key, &saved.upload_id)?;
            self.pending = None;
        }
        self.control.replace(None)
    }

    fn run(&mut self, path: &Path, policy: UploadPolicy) -> StoreResult<UploadOutcome> {
        self.control.check()?;
        if let Some(record) = self.control.trusted_resource() {
            if record.digest != self.resource.digest
                || record.byte_len != self.resource.byte_len
                || record.resource_space_id != self.resource.resource_space_id
            {
                return Err(StoreError::Changed);
            }
            return Ok(UploadOutcome::Indexed);
        }
        let multipart = policy.multipart(self.resource.byte_len)?;
        let mut source = Source::open(path, self.resource.byte_len)?;
        if self
            .pending
            .as_ref()
            .is_some_and(|saved| saved.source != source.evidence)
        {
            return Err(StoreError::Changed);
        }
        let tag = match self.existing() {
            Err(StoreError::Missing) if multipart => {
                if !self.client.multipart_verified {
                    return Err(StoreError::Incompatible);
                }
                self.multipart(&mut source, policy.part_size)?
            }
            Err(StoreError::Missing) => {
                self.discard()?;
                self.single(&mut source)?
            }
            result => result?,
        };
        self.control.check()?;
        source.check()?;
        Ok(UploadOutcome::Verified { token: tag })
    }

    fn single(&mut self, source: &mut Source<'_>) -> StoreResult<String> {
        let length = usize::try_from(self.resource.byte_len).map_err(|_| StoreError::Invalid)?;
        let bytes = source.read(length)?;
        let read = bytes.len() as u64;
        if Digest::of(&bytes) != self.resource.digest {
            self.client
                .accounting
                .add(ReadStage::UploadSourceChanged, read);
            return Err(StoreError::Changed);
        }
        if let Err(error) = self.control.check() {
            self.client.accounting.add(ReadStage::UploadSend, read);
            return Err(error);
        }
        if let Err(error) = source.check() {
            self.client
                .accounting
                .add(ReadStage::UploadSourceChanged, read);
            return Err(error);
        }
        self.client.accounting.add(ReadStage::UploadSend, read);
        self.control.before_write()?;
        let result = self.client.put_original(&self.key, bytes);
        self.reconcile(result)
    }

    fn reconcile(&mut self, result: StoreResult<String>) -> StoreResult<String> {
        match result {
            Err(error @ (StoreError::Changed | StoreError::Unknown)) => {
                self.control.check()?;
                match self.existing() {
                    Err(StoreError::Missing) => Err(error),
                    other => other,
                }
            }
            other => other,
        }
    }

    // Unreferenced existing bytes and race winners carry no trusted receipt.
    // Verify the actual body, including EOF. Never interpret an ETag as a hash.
    fn existing(&mut self) -> StoreResult<String> {
        let mut response = self
            .client
            .request(Method::GET, &self.key, &[], &[], vec![])?;
        if response.status() != StatusCode::OK
            || response.content_length() != Some(self.resource.byte_len)
        {
            return Err(StoreError::Invalid);
        }
        let token = etag(&response)?;
        let mut hash = blake3::Hasher::new();
        let mut buffer = vec![0; 64 * 1024];
        let mut remaining = self.resource.byte_len;
        loop {
            let read = response
                .read(&mut buffer)
                .map_err(|_| StoreError::Unavailable)?;
            if read == 0 {
                break;
            }
            remaining = remaining
                .checked_sub(read as u64)
                .ok_or(StoreError::Invalid)?;
            self.client
                .accounting
                .add(ReadStage::UploadRemoteVerify, read as u64);
            hash.update(&buffer[..read]);
            self.control.check()?;
        }
        if remaining != 0 || hash.finalize().to_hex().as_str() != self.resource.digest.to_string() {
            return Err(StoreError::Invalid);
        }
        Ok(token)
    }
}
