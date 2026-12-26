//! S3 conditional claim storage and guarded file transfer adapter.
use crate::upload::{UploadCheckpoint, UploadControl, UploadOutcome, UploadPolicy};
use crate::{bounded, etag, valid_token, S3Client};
use echo_core::application::ports::object_store::claims::{
    ClaimGuard, ClaimStore, ObservedClaim, OriginalMetadata, OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::domain::object_store::{
    claim_key, Claim, Digest, Document, Resource, MAX_CLAIM_BYTES,
};
use reqwest::{header, Method, StatusCode};
use std::path::Path;
use uuid::Uuid;

impl ClaimStore for S3Client {
    fn read_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
    ) -> StoreResult<Option<ObservedClaim>> {
        if resource_space_id.is_nil() {
            return Err(StoreError::Invalid);
        }
        let key = claim_key(resource_space_id, digest);
        let response = match self.request(Method::GET, &key, &[], &[], vec![]) {
            Ok(response) => response,
            Err(StoreError::Missing) => return Ok(None),
            Err(error) => return Err(error),
        };
        if response.status() != StatusCode::OK {
            return Err(StoreError::Invalid);
        }
        let token = etag(&response)?;
        let claim = Claim::decode(&bounded(response, MAX_CLAIM_BYTES)?)?;
        if claim.resource_space_id != resource_space_id || claim.digest != digest {
            return Err(StoreError::Invalid);
        }
        Ok(Some(ObservedClaim { claim, token }))
    }

    fn create_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        claim: &Claim,
    ) -> StoreResult<String> {
        self.require_verified()?;
        check_key(resource_space_id, digest, claim)?;
        let response = self.request(
            Method::PUT,
            &claim_key(resource_space_id, digest),
            &[],
            &[("if-none-match", "*")],
            claim.encode()?,
        )?;
        if response.status() != StatusCode::OK {
            return Err(StoreError::Unknown);
        }
        etag(&response).map_err(|_| StoreError::Unknown)
    }

    fn replace_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        expected: &str,
        claim: &Claim,
    ) -> StoreResult<String> {
        self.require_verified()?;
        if !valid_token(expected) {
            return Err(StoreError::Invalid);
        }
        check_key(resource_space_id, digest, claim)?;
        let response = self.request(
            Method::PUT,
            &claim_key(resource_space_id, digest),
            &[],
            &[("if-match", expected)],
            claim.encode()?,
        )?;
        if response.status() != StatusCode::OK {
            return Err(StoreError::Unknown);
        }
        etag(&response).map_err(|_| StoreError::Unknown)
    }

    fn delete_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        token: &str,
    ) -> StoreResult<()> {
        self.require_verified()?;
        if resource_space_id.is_nil() || !valid_token(token) {
            return Err(StoreError::Invalid);
        }
        let response = self.send(
            Method::DELETE,
            &claim_key(resource_space_id, digest),
            &[],
            &[("if-match", token)],
            vec![],
        )?;
        match response.status() {
            StatusCode::NO_CONTENT => Ok(()),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(StoreError::Denied),
            StatusCode::NOT_FOUND => Err(StoreError::Missing),
            StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT => Err(StoreError::Changed),
            StatusCode::BAD_REQUEST
            | StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::NOT_IMPLEMENTED => Err(StoreError::Incompatible),
            _ => Err(StoreError::Unknown),
        }
    }

    fn head_original(&self, resource: &Resource) -> StoreResult<Option<OriginalMetadata>> {
        if resource.resource_space_id.is_nil() || resource.byte_len == 0 {
            return Err(StoreError::Invalid);
        }
        let response = match self.request(Method::HEAD, &resource.key(), &[], &[], vec![]) {
            Ok(response) => response,
            Err(StoreError::Missing) => return Ok(None),
            Err(error) => return Err(error),
        };
        if response.status() != StatusCode::OK {
            return Err(StoreError::Invalid);
        }
        let token = etag(&response)?;
        let byte_len = response
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or(StoreError::Invalid)?;
        Ok(Some(OriginalMetadata { byte_len, token }))
    }
}

fn check_key(resource_space_id: Uuid, digest: Digest, claim: &Claim) -> StoreResult<()> {
    if resource_space_id.is_nil()
        || claim.resource_space_id != resource_space_id
        || claim.digest != digest
    {
        Err(StoreError::Invalid)
    } else {
        Ok(())
    }
}

/// File-backed original transfer that passes the claim guard through the
/// resumable upload control. The caller owns the private checkpoint control.
pub struct FileTransfer<'a> {
    client: &'a S3Client,
    path: &'a Path,
    policy: UploadPolicy,
    control: &'a mut dyn UploadControl,
}

impl<'a> FileTransfer<'a> {
    pub fn new(client: &'a S3Client, path: &'a Path, control: &'a mut dyn UploadControl) -> Self {
        Self {
            client,
            path,
            policy: UploadPolicy::default(),
            control,
        }
    }

    #[must_use]
    pub const fn with_policy(mut self, policy: UploadPolicy) -> Self {
        self.policy = policy;
        self
    }
}

impl OriginalTransfer for FileTransfer<'_> {
    fn transfer(
        &mut self,
        resource: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal> {
        let Self {
            client,
            path,
            policy,
            control,
        } = self;
        let mut control = GuardedControl {
            inner: &mut **control,
            guard,
        };
        match client.upload_file(resource, path, *policy, &mut control)? {
            UploadOutcome::Indexed => Ok(UploadedOriginal::Indexed),
            UploadOutcome::Verified { token } => Ok(UploadedOriginal::Verified { token }),
        }
    }
}

struct GuardedControl<'a> {
    inner: &'a mut dyn UploadControl,
    guard: &'a mut dyn ClaimGuard,
}

impl UploadControl for GuardedControl<'_> {
    fn trusted_resource(&self) -> Option<&Resource> {
        self.guard
            .trusted_resource()
            .map_or_else(|| self.inner.trusted_resource(), Some)
    }

    fn check(&mut self) -> StoreResult<()> {
        self.inner.check()?;
        self.guard.check()
    }

    fn before_write(&mut self) -> StoreResult<()> {
        self.inner.before_write()?;
        self.guard.before_write()
    }

    fn before_complete(&mut self) -> StoreResult<()> {
        self.inner.before_complete()?;
        self.guard.before_complete()
    }

    fn load(&mut self) -> StoreResult<Option<UploadCheckpoint>> {
        self.inner.load()
    }

    fn replace(&mut self, checkpoint: Option<&UploadCheckpoint>) -> StoreResult<()> {
        self.inner.replace(checkpoint)
    }
}
