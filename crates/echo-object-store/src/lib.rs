//! Blocking scoped S3 adapter. Construct and use it on a dedicated worker.
//! Only sanitized Core errors cross the transport boundary.
mod claims;
mod conditions;
mod content;
mod contract;
mod transfer;
mod upload;
pub use claims::FileTransfer;
pub use conditions::Probe;
pub use contract::TransferCapabilities;
pub use upload::{
    UploadCheckpoint, UploadCheckpointFile, UploadControl, UploadOutcome, UploadPolicy,
};
mod endpoint;
mod listing;
mod maintenance;
mod signing;
mod version;

pub use endpoint::{Addressing, Endpoint};
pub use signing::Credentials;

use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::application::read_accounting::ReadAccounting;
use reqwest::blocking::{Client, Response};
use reqwest::{Certificate, Method, StatusCode};
use std::fmt;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;
use time::OffsetDateTime;

#[derive(Clone)]
pub struct S3Client {
    verified: bool,
    multipart_verified: bool,
    client: Client,
    endpoint: Endpoint,
    credentials: Arc<Credentials>,
    accounting: Arc<ReadAccounting>,
}

impl fmt::Debug for S3Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("S3Client([redacted])")
    }
}

impl S3Client {
    /// # Errors
    /// Returns an opaque error if a verifying HTTPS client cannot be built.
    pub fn new(endpoint: Endpoint, credentials: Credentials) -> StoreResult<Self> {
        Self::build(endpoint, credentials, None)
    }

    /// Add a user-selected CA for a private service while keeping server
    /// certificate chain and hostname validation enabled.
    ///
    /// # Errors
    /// Rejects invalid PEM and reports TLS initialization failure.
    pub fn with_ca_pem(
        endpoint: Endpoint,
        credentials: Credentials,
        pem: &[u8],
    ) -> StoreResult<Self> {
        let ca = Certificate::from_pem(pem).map_err(|_| StoreError::Invalid)?;
        Self::build(endpoint, credentials, Some(ca))
    }

    fn build(
        endpoint: Endpoint,
        credentials: Credentials,
        ca: Option<Certificate>,
    ) -> StoreResult<Self> {
        let mut builder = Client::builder()
            .use_rustls_tls()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(90));
        if let Some(ca) = ca {
            builder = builder.add_root_certificate(ca);
        }
        let client = builder.build().map_err(|_| StoreError::Unavailable)?;
        Ok(Self {
            verified: false,
            multipart_verified: false,
            client,
            endpoint,
            credentials: Arc::new(credentials),
            accounting: Arc::new(ReadAccounting::new()),
        })
    }

    /// Per-stage local read accounting for transfer and upload work.
    #[must_use]
    pub fn read_accounting(&self) -> &ReadAccounting {
        &self.accounting
    }

    /// Response bodies are consumed only by a bounded reader or a streaming
    /// transfer. Never expose reqwest errors, response XML or signed headers.
    pub(crate) fn request(
        &self,
        method: Method,
        key: &str,
        query: &[(&str, &str)],
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> StoreResult<Response> {
        let writing = !method.is_safe();
        let failure = if writing {
            StoreError::Unknown
        } else {
            StoreError::Unavailable
        };
        let response = self.send(method, key, query, headers, body)?;
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(StoreError::Denied),
            StatusCode::NOT_FOUND => Err(StoreError::Missing),
            StatusCode::PRECONDITION_FAILED
            | StatusCode::CONFLICT
            | StatusCode::RANGE_NOT_SATISFIABLE => Err(StoreError::Changed),
            StatusCode::NOT_MODIFIED
                if !writing && headers.iter().any(|(n, _)| *n == "if-none-match") =>
            {
                Ok(response)
            }
            code if code.is_success() => Ok(response),
            code if code.is_redirection() => Err(StoreError::Incompatible),
            code if code.is_server_error()
                || code == StatusCode::REQUEST_TIMEOUT
                || code == StatusCode::TOO_MANY_REQUESTS =>
            {
                Err(failure)
            }
            _ => Err(StoreError::Invalid),
        }
    }

    // Capability checks must distinguish a forbidden delete (403) from
    // invalid credentials (401). Normal operations use the sanitized request.
    fn send(
        &self,
        method: Method,
        key: &str,
        query: &[(&str, &str)],
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> StoreResult<Response> {
        self.authorize(&method, key, query, headers)?;
        let url = self.endpoint.url(key, query)?;
        let signed = self.credentials.sign(
            &self.endpoint.region,
            &method,
            &url,
            headers,
            &body,
            OffsetDateTime::now_utc(),
        )?;
        let writing = !method.is_safe();
        let failure = if writing {
            StoreError::Unknown
        } else {
            StoreError::Unavailable
        };
        self.client
            .request(method, url)
            .headers(signed)
            .body(body)
            .send()
            .map_err(|_| failure)
    }

    fn authorize(
        &self,
        method: &Method,
        key: &str,
        query: &[(&str, &str)],
        headers: &[(&str, &str)],
    ) -> StoreResult<()> {
        let upload = query.iter().any(|(k, v)| *k == "uploadId" && !v.is_empty());
        let matching = headers
            .iter()
            .any(|(k, v)| *k == "if-match" && valid_token(v));
        let creating = headers.contains(&("if-none-match", "*"));
        let allowed = match *method {
            Method::GET | Method::HEAD => true,
            Method::PUT if !key.is_empty() => {
                (upload && query.iter().any(|(k, _)| *k == "partNumber"))
                    || creating
                    || (matching
                        && (key == "head.json"
                            || key.starts_with("claims/")
                            || key.starts_with("probe/")))
            }
            Method::POST if !key.is_empty() => {
                query.contains(&("uploads", "")) || (upload && creating)
            }
            Method::DELETE if key.starts_with("claims/") || key.starts_with("probe/") => {
                matching || upload
            }
            Method::DELETE if key.starts_with("blobs/") || key.starts_with("pages/") => {
                (upload && key.starts_with("blobs/"))
                    || (self.credentials.permits_cleanup() && matching)
            }
            _ => false,
        };
        if allowed {
            Ok(())
        } else {
            Err(StoreError::Denied)
        }
    }
}

fn valid_token(value: &str) -> bool {
    (3..=256).contains(&value.len())
        && value.starts_with('"')
        && value.ends_with('"')
        && value.as_bytes()[1..value.len() - 1]
            .iter()
            .all(|b| b.is_ascii_graphic() && !matches!(*b, b'"' | b'\\'))
}

pub(crate) fn etag(response: &Response) -> StoreResult<String> {
    let mut tokens = response.headers().get_all(reqwest::header::ETAG).iter();
    let first = tokens.next();
    if tokens.next().is_some() {
        return Err(StoreError::Invalid);
    }
    first
        .and_then(|v| v.to_str().ok())
        .filter(|v| valid_token(v))
        .map(str::to_owned)
        .ok_or(StoreError::Invalid)
}

pub(crate) fn bounded(response: Response, limit: usize) -> StoreResult<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err(StoreError::Invalid);
    }
    let mut bytes = Vec::new();
    response
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| StoreError::Unavailable)?;
    if bytes.len() > limit {
        return Err(StoreError::Invalid);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{Addressing, Credentials, Endpoint, Method, S3Client, StoreError};

    fn endpoint() -> Endpoint {
        Endpoint::new(
            "https://s3.example.com:9443",
            "us-east-1",
            "test-bucket",
            "root",
            Addressing::VirtualHost,
        )
        .unwrap()
    }

    #[test]
    fn delete_needs_a_scoped_key_matching_token_and_the_right_grant() {
        let sync = S3Client::new(endpoint(), Credentials::new("user", "secret").unwrap()).unwrap();
        let maintenance = S3Client::new(
            endpoint(),
            Credentials::for_cleanup("admin", "secret").unwrap(),
        )
        .unwrap();
        let condition = [("if-match", "\"etag\"")];
        for key in ["blobs/original", "pages/catalog"] {
            assert_eq!(
                sync.authorize(&Method::DELETE, key, &[], &condition),
                Err(StoreError::Denied)
            );
            assert_eq!(
                maintenance.authorize(&Method::DELETE, key, &[], &[]),
                Err(StoreError::Denied)
            );
            maintenance
                .authorize(&Method::DELETE, key, &[], &condition)
                .unwrap();
        }
        for key in ["head.json", "user-file", ""] {
            assert_eq!(
                maintenance.authorize(&Method::DELETE, key, &[], &condition),
                Err(StoreError::Denied)
            );
        }
        sync.authorize(&Method::DELETE, "claims/held", &[], &condition)
            .unwrap();
        assert_eq!(
            sync.authorize(&Method::PUT, "head.json", &[], &[]),
            Err(StoreError::Denied)
        );
        assert_eq!(
            sync.authorize(&Method::PUT, "blobs/original", &[], &condition),
            Err(StoreError::Denied)
        );
    }

    #[test]
    fn virtual_host_query_encoding_and_prefix_are_exact() {
        let target = endpoint();
        let url = target
            .url("blobs/one", &[("uploadId", "a+/="), ("partNumber", "1")])
            .unwrap();
        assert_eq!(url.as_str(), "https://test-bucket.s3.example.com:9443/root/blobs/one?partNumber=1&uploadId=a%2B%2F%3D");
        assert!(target.url("", &[("prefix", "root/pages/")]).is_ok());
        assert!(target.url("", &[("prefix", "root2/")]).is_err());
        assert!(target
            .url("", &[("prefix", "root/"), ("prefix", "other/")])
            .is_err());
        for alias in ["/other", "../other", "a/../b", "a/%2e%2e/b", "a\\b"] {
            assert!(target.url(alias, &[]).is_err());
        }
    }
}
