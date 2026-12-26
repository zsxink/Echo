//! S3-backed maintenance reads and conditional cleanup deletes. Ordinary sync
//! credentials cannot issue these deletes; cleanup requires its own grant.
use crate::listing;
use crate::{bounded, etag, valid_token, S3Client};
use echo_core::application::ports::object_store::maintenance::{
    MaintenanceStore, MultipartUpload, RemoteObject, VersionListing,
};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use reqwest::{header, Method, StatusCode};

const MAX_READ: usize = 64 * 1024 * 1024;

impl MaintenanceStore for S3Client {
    fn list_objects(&self, prefix: &str) -> StoreResult<Vec<RemoteObject>> {
        listing::list_objects(self, prefix)
    }

    fn head_object(&self, key: &str) -> StoreResult<RemoteObject> {
        if key.is_empty() {
            return Err(StoreError::Invalid);
        }
        let response = self.request(Method::HEAD, key, &[], &[], vec![])?;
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
        let modified_epoch_secs = response
            .headers()
            .get(header::LAST_MODIFIED)
            .and_then(|value| value.to_str().ok())
            .and_then(listing::parse_http_date);
        Ok(RemoteObject {
            key: key.to_owned(),
            byte_len,
            token,
            modified_epoch_secs,
        })
    }

    fn read_object(&self, key: &str, limit: usize) -> StoreResult<Vec<u8>> {
        if key.is_empty() || limit == 0 || limit > MAX_READ {
            return Err(StoreError::Invalid);
        }
        let response = self.request(Method::GET, key, &[], &[], vec![])?;
        if response.status() != StatusCode::OK {
            return Err(StoreError::Invalid);
        }
        bounded(response, limit)
    }

    fn list_multipart_uploads(&self, prefix: &str) -> StoreResult<Vec<MultipartUpload>> {
        listing::list_uploads(self, prefix)
    }

    fn list_versions(&self, prefix: &str) -> StoreResult<VersionListing> {
        listing::list_versions(self, prefix)
    }

    fn delete_object(&self, key: &str, token: &str) -> StoreResult<()> {
        if !self.credentials.permits_cleanup() {
            return Err(StoreError::Denied);
        }
        if key.is_empty() || !valid_token(token) {
            return Err(StoreError::Invalid);
        }
        let response = self.send(Method::DELETE, key, &[], &[("if-match", token)], vec![])?;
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
}
