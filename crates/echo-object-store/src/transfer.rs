//! Checked S3 primitives shared by the capability probe and resumable transfers.
use crate::{bounded, etag, valid_token, S3Client};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use reqwest::{blocking::Response, header::CONTENT_RANGE, Method, StatusCode};
use serde::Deserialize;
use std::fmt::Write;

#[derive(Deserialize)]
enum Initiated {
    InitiateMultipartUploadResult {
        #[serde(rename = "UploadId")]
        upload_id: String,
    },
}

#[derive(Deserialize)]
enum Completed {
    CompleteMultipartUploadResult {
        #[serde(rename = "ETag")]
        etag: String,
    },
}

impl S3Client {
    pub(crate) fn begin_upload(&self, key: &str) -> StoreResult<String> {
        self.require_verified()?;
        let res = self.request(Method::POST, key, &[("uploads", "")], &[], vec![])?;
        if res.status() != StatusCode::OK {
            return Err(StoreError::Unknown);
        }
        let Initiated::InitiateMultipartUploadResult { upload_id } =
            quick_xml::de::from_reader(bounded(res, 16 * 1024)?.as_slice())
                .map_err(|_| StoreError::Invalid)?;
        if !(1..=2048).contains(&upload_id.len()) {
            return Err(StoreError::Invalid);
        }
        Ok(upload_id)
    }

    pub(crate) fn put_part(
        &self,
        key: &str,
        id: &str,
        number: u16,
        bytes: Vec<u8>,
    ) -> StoreResult<String> {
        self.require_verified()?;
        if !(1..=10_000).contains(&number) || id.is_empty() {
            return Err(StoreError::Invalid);
        }
        let res = self.request(
            Method::PUT,
            key,
            &[("uploadId", id), ("partNumber", &number.to_string())],
            &[],
            bytes,
        )?;
        if res.status() != StatusCode::OK {
            return Err(StoreError::Unknown);
        }
        etag(&res)
    }

    pub(crate) fn complete_upload(
        &self,
        key: &str,
        id: &str,
        tags: &[String],
    ) -> StoreResult<String> {
        self.require_verified()?;
        if !(1..=10_000).contains(&tags.len()) || id.is_empty() {
            return Err(StoreError::Invalid);
        }
        let mut body = String::from("<CompleteMultipartUpload>");
        for (i, tag) in tags.iter().enumerate() {
            if !valid_token(tag) {
                return Err(StoreError::Invalid);
            }
            write!(
                body,
                "<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>",
                i + 1,
                quick_xml::escape::escape(tag)
            )
            .map_err(|_| StoreError::Invalid)?;
        }
        body.push_str("</CompleteMultipartUpload>");
        let response = self.request(
            Method::POST,
            key,
            &[("uploadId", id)],
            &[("content-type", "application/xml"), ("if-none-match", "*")],
            body.into_bytes(),
        )?;
        // A 200 alone is not proof. Multipart completion can embed an XML
        // error after sending the status line, including on a broken proxy.
        if response.status() != StatusCode::OK {
            return Err(StoreError::Unknown);
        }
        let bytes = bounded(response, 64 * 1024).map_err(|_| StoreError::Unknown)?;
        let Completed::CompleteMultipartUploadResult { etag } =
            quick_xml::de::from_reader(bytes.as_slice()).map_err(|_| StoreError::Unknown)?;
        if !valid_token(&etag) {
            return Err(StoreError::Unknown);
        }
        Ok(etag)
    }

    pub(crate) fn abort_upload(&self, key: &str, id: &str) -> StoreResult<()> {
        if id.is_empty() {
            return Err(StoreError::Invalid);
        }
        match self.request(Method::DELETE, key, &[("uploadId", id)], &[], vec![]) {
            Ok(res) if res.status() == StatusCode::NO_CONTENT => Ok(()),
            Err(StoreError::Missing) => Ok(()),
            Ok(_) => Err(StoreError::Unknown),
            Err(e) => Err(e),
        }
    }

    /// Abort one incomplete multipart upload under this client's scope.
    ///
    /// # Errors
    /// Requires a cleanup credential, rejects empty keys or ids and reports
    /// denied, missing or unexpected server failures. Aborting an already
    /// missing upload succeeds, making repeated cleanup idempotent.
    pub fn abort_multipart_upload(&self, key: &str, id: &str) -> StoreResult<()> {
        if !self.credentials.permits_cleanup() {
            return Err(StoreError::Denied);
        }
        if key.is_empty() {
            return Err(StoreError::Invalid);
        }
        self.abort_upload(key, id)
    }

    pub(crate) fn range(
        &self,
        key: &str,
        token: &str,
        offset: u64,
        total: u64,
    ) -> StoreResult<Response> {
        if offset >= total || !valid_token(token) {
            return Err(StoreError::Invalid);
        }
        let res = self.request(
            Method::GET,
            key,
            &[],
            &[("range", &format!("bytes={offset}-")), ("if-match", token)],
            vec![],
        )?;
        let expected = format!("bytes {offset}-{}/{total}", total - 1);
        if res.status() == StatusCode::OK || etag(&res)? != token {
            return Err(StoreError::Changed);
        }
        if res.status() != StatusCode::PARTIAL_CONTENT
            || res.headers().get_all(CONTENT_RANGE).iter().count() != 1
            || res.content_length() != Some(total - offset)
            || res
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                != Some(expected.as_str())
        {
            return Err(StoreError::Invalid);
        }
        Ok(res)
    }

    pub(crate) fn delete_matching(&self, key: &str, token: &str) -> StoreResult<()> {
        let res = self.request(Method::DELETE, key, &[], &[("if-match", token)], vec![])?;
        if res.status() != StatusCode::NO_CONTENT {
            return Err(StoreError::Unknown);
        }
        Ok(())
    }
}
