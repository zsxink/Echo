//! A single HTTPS origin, bucket and dedicated object-key prefix.
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use reqwest::Url;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Addressing {
    Path,
    VirtualHost,
}

#[derive(Clone, Eq, PartialEq)]
pub struct Endpoint {
    origin: Url,
    pub(crate) region: String,
    pub(crate) prefix: String,
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Endpoint([redacted])")
    }
}

impl Endpoint {
    /// The prefix is a relative key without leading/trailing slashes.
    /// Only the bucket name may affect the host for virtual addressing.
    ///
    /// # Errors
    /// Rejects credentials, paths, non-HTTPS schemes and ambiguous key segments.
    pub fn new(
        origin: &str,
        region: &str,
        bucket: &str,
        prefix: &str,
        addressing: Addressing,
    ) -> StoreResult<Self> {
        let authority = origin.strip_prefix("https://").ok_or(StoreError::Invalid)?;
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        if authority.is_empty()
            || authority.contains(['@', '/', '?', '#', '\\', '%'])
            || authority.bytes().any(|c| !c.is_ascii_graphic())
            || region.is_empty()
            || region.len() > 63
            || !region
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            || !(3..=63).contains(&bucket.len())
            || bucket.parse::<std::net::Ipv4Addr>().is_ok()
            || !bucket.split('.').all(valid_label)
            || !valid_key(prefix)
            || prefix.len() > 768
        {
            return Err(StoreError::Invalid);
        }
        let mut url = Url::parse(origin).map_err(|_| StoreError::Invalid)?;
        if url.host().is_none() || url.port() == Some(0) {
            return Err(StoreError::Invalid);
        }
        match addressing {
            Addressing::Path => url.set_path(&format!("/{bucket}/")),
            Addressing::VirtualHost => {
                let domain = url.domain().ok_or(StoreError::Invalid)?;
                if !domain.split('.').all(valid_label) || domain.len() + bucket.len() > 252 {
                    return Err(StoreError::Invalid);
                }
                url.set_host(Some(&format!("{bucket}.{domain}")))
                    .map_err(|_| StoreError::Invalid)?;
            }
        }
        Ok(Self {
            origin: url,
            region: region.to_owned(),
            prefix: format!("{prefix}/"),
        })
    }

    pub(crate) fn url(&self, key: &str, query: &[(&str, &str)]) -> StoreResult<Url> {
        let mut url = self.origin.clone();
        if key.is_empty() {
            // Bucket enumeration and version listing must be explicitly scoped
            // to the configured prefix. Bucket versioning state is the only
            // unscoped bucket read allowed by the adapter.
            let bucket_config = query.len() == 1 && query[0] == ("versioning", "");
            if !bucket_config {
                let mut prefixes = query.iter().filter(|(k, _)| *k == "prefix");
                if !prefixes
                    .next()
                    .is_some_and(|(_, p)| p.starts_with(&self.prefix))
                    || prefixes.next().is_some()
                {
                    return Err(StoreError::Denied);
                }
            }
        } else {
            if !valid_key(key) || self.prefix.len() + key.len() > 1024 {
                return Err(StoreError::Invalid);
            }
            let path = format!("{}{}", self.prefix, key);
            let encoded = path.split('/').map(encode).collect::<Vec<_>>().join("/");
            url.set_path(&format!("{}{encoded}", self.origin.path()));
        }
        if !query.is_empty() {
            let mut pairs: Vec<_> = query.iter().map(|(k, v)| (encode(k), encode(v))).collect();
            pairs.sort_unstable();
            let encoded = pairs
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&");
            url.set_query(Some(&encoded));
        }
        Ok(url)
    }
}

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn valid_key(value: &str) -> bool {
    value.split('/').all(|part| {
        !matches!(part, "" | "." | "..")
            && part.trim() == part
            && !part.contains(['\\', '%', '?', '#', ':'])
            && !part.chars().any(char::is_control)
    })
}

/// `SigV4` requires hexadecimal escapes in uppercase and spaces as %20.
fn encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut result = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            result.push(byte as char);
        } else {
            result.push('%');
            result.push(HEX[usize::from(byte >> 4)] as char);
            result.push(HEX[usize::from(byte & 15)] as char);
        }
    }
    result
}
