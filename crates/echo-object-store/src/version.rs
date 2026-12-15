//! `ETag` is the publication condition; BLAKE3 authenticates page bytes.
use crate::{bounded, etag, valid_token, S3Client};
use echo_core::application::ports::object_store::{
    Condition, Snapshot, StoreError, StoreResult, VersionStore,
};
use echo_core::domain::object_store::{
    Digest, Document, Head, Mode, PageRef, FORMAT_VERSION, MAX_HEAD_BYTES, MAX_INDEX_BYTES,
};
use reqwest::{Method, StatusCode};

impl VersionStore for S3Client {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        if known.is_some_and(|token| !valid_token(token)) {
            return Err(StoreError::Invalid);
        }
        let filter = known.map(|value| ("if-none-match", value));
        let response = self.request(Method::GET, "head.json", &[], filter.as_slice(), vec![])?;
        match response.status() {
            StatusCode::NOT_MODIFIED if known.is_some() => Ok(None),
            StatusCode::OK => {
                let token = etag(&response)?;
                let head = Head::decode(&bounded(response, MAX_HEAD_BYTES)?)?;
                Ok(Some(Snapshot { head, token }))
            }
            _ => Err(StoreError::Invalid),
        }
    }

    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String> {
        if candidate.min_writer_version != FORMAT_VERSION {
            return Err(StoreError::Incompatible);
        }
        let header = match condition {
            Condition::Create
                if candidate.version == 1
                    && candidate.mode == Mode::Initializing
                    && candidate.indexes.is_empty()
                    && candidate.receipts.is_empty() =>
            {
                ("if-none-match", "*")
            }
            Condition::Match(token) if valid_token(token) && candidate.version > 1 => {
                ("if-match", token)
            }
            _ => return Err(StoreError::Invalid),
        };
        self.require_verified()?;
        if matches!(condition, Condition::Create) {
            self.ensure_empty()?;
        }
        let response = self.request(
            Method::PUT,
            "head.json",
            &[],
            &[header],
            candidate.encode()?,
        )?;
        if response.status() != StatusCode::OK {
            return Err(StoreError::Unknown);
        }
        etag(&response).map_err(|_| StoreError::Unknown)
    }

    fn page(&self, reference: &PageRef) -> StoreResult<Vec<u8>> {
        reference.validate(MAX_INDEX_BYTES)?;
        let response = self.request(Method::GET, &reference.key, &[], &[], vec![])?;
        if response.status() != StatusCode::OK {
            return Err(StoreError::Invalid);
        }
        let bytes = bounded(response, reference.byte_len)?;
        verify_page(reference, &bytes)?;
        Ok(bytes)
    }

    fn create_page(&self, reference: &PageRef, bytes: &[u8]) -> StoreResult<()> {
        reference.validate(MAX_INDEX_BYTES)?;
        verify_page(reference, bytes)?;
        self.require_verified()?;
        let response = self.request(
            Method::PUT,
            &reference.key,
            &[],
            &[("if-none-match", "*")],
            bytes.to_owned(),
        )?;
        if response.status() != StatusCode::OK {
            return Err(StoreError::Unknown);
        }
        Ok(())
    }
}

fn verify_page(reference: &PageRef, bytes: &[u8]) -> StoreResult<()> {
    if bytes.len() != reference.byte_len || Digest::of(bytes) != reference.digest {
        return Err(StoreError::Invalid);
    }
    Ok(())
}
