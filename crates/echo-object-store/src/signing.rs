//! AWS Signature Version 4 for S3. The canonical target and headers are also
//! used for transmission, so there is no independently rebuilt request path.
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use hmac::{Hmac, KeyInit, Mac};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION};
use reqwest::{Method, Url};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use time::OffsetDateTime;
use zeroize::Zeroizing;

pub struct Credentials {
    access: Zeroizing<String>,
    secret: Zeroizing<String>,
    cleanup: bool,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credentials([redacted])")
    }
}

impl Credentials {
    /// Ordinary sync and repair credentials cannot delete pages or originals.
    ///
    /// # Errors
    /// Rejects absent keys and characters that can alter the header grammar.
    pub fn new(access: &str, secret: &str) -> StoreResult<Self> {
        if !(1..=256).contains(&access.len())
            || !access
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.@".contains(&b))
            || !(1..=4096).contains(&secret.len())
            || !secret.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(StoreError::Invalid);
        }
        Ok(Self {
            access: Zeroizing::new(access.to_owned()),
            secret: Zeroizing::new(secret.to_owned()),
            cleanup: false,
        })
    }

    /// Construct a separate credential for explicitly confirmed maintenance.
    ///
    /// # Errors
    /// Rejects malformed credentials as in [`Self::new`].
    pub fn for_cleanup(access: &str, secret: &str) -> StoreResult<Self> {
        let mut credentials = Self::new(access, secret)?;
        credentials.cleanup = true;
        Ok(credentials)
    }

    /// Local guard only. The server must also authorize each conditional delete.
    #[must_use]
    pub const fn permits_cleanup(&self) -> bool {
        self.cleanup
    }

    pub(crate) fn sign(
        &self,
        region: &str,
        method: &Method,
        url: &Url,
        extra: &[(&str, &str)],
        body: &[u8],
        now: OffsetDateTime,
    ) -> StoreResult<HeaderMap> {
        let date = format!(
            "{:04}{:02}{:02}",
            now.year(),
            u8::from(now.month()),
            now.day()
        );
        let stamp = format!(
            "{date}T{:02}{:02}{:02}Z",
            now.hour(),
            now.minute(),
            now.second()
        );
        let payload = hex::encode(Sha256::digest(body));
        let mut host = url.host_str().ok_or(StoreError::Invalid)?.to_owned();
        if let Some(port) = url.port() {
            host = format!("{host}:{port}");
        }
        let mut fields = BTreeMap::from([
            ("host", host.as_str()),
            ("x-amz-content-sha256", payload.as_str()),
            ("x-amz-date", stamp.as_str()),
        ]);
        for &(name, value) in extra {
            if !matches!(
                name,
                "range" | "if-match" | "if-none-match" | "content-type" | "content-md5"
            ) || fields.insert(name, value).is_some()
                || value.trim() != value
                || value.contains("  ")
            {
                return Err(StoreError::Invalid);
            }
        }
        let names = fields.keys().copied().collect::<Vec<_>>().join(";");
        let mut headers = HeaderMap::new();
        let mut canonical = String::new();
        for (name, value) in fields {
            headers.insert(
                HeaderName::from_bytes(name.as_bytes()).map_err(|_| StoreError::Invalid)?,
                HeaderValue::from_str(value).map_err(|_| StoreError::Invalid)?,
            );
            canonical.push_str(name);
            canonical.push(':');
            canonical.push_str(value);
            canonical.push('\n');
        }
        let request = format!(
            "{method}\n{}\n{}\n{canonical}\n{names}\n{payload}",
            url.path(),
            url.query().unwrap_or_default()
        );
        let scope = format!("{date}/{region}/s3/aws4_request");
        let to_sign = format!(
            "AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}",
            hex::encode(Sha256::digest(request))
        );
        let secret = Zeroizing::new(format!("AWS4{}", self.secret.as_str()));
        let day = mac(secret.as_bytes(), &date)?;
        let regional = mac(&day, region)?;
        let service = mac(&regional, "s3")?;
        let key = mac(&service, "aws4_request")?;
        let signature = hex::encode(&*mac(&key, &to_sign)?);
        let text = Zeroizing::new(format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={signature}",
            self.access.as_str()
        ));
        let mut authorization = HeaderValue::from_str(&text).map_err(|_| StoreError::Invalid)?;
        authorization.set_sensitive(true);
        headers.insert(AUTHORIZATION, authorization);
        Ok(headers)
    }
}

fn mac(key: &[u8], message: &str) -> StoreResult<Zeroizing<Vec<u8>>> {
    let mut hmac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| StoreError::Invalid)?;
    hmac.update(message.as_bytes());
    Ok(Zeroizing::new(hmac.finalize().into_bytes().to_vec()))
}
