//! An unverified origin may only be read or exercised under a fresh probe key.
use crate::{bounded, etag, S3Client};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct Probe {
    /// Ordinary accounts commonly lack `DeleteObject`. Leave this key for
    /// explicit maintenance, never widen privileges to remove a probe.
    pub residual: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Listing {
    prefix: String,
    is_truncated: bool,
    key_count: usize,
    #[serde(default)]
    contents: Vec<Entry>,
    next_continuation_token: Option<String>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "Key")]
    key: String,
}

impl S3Client {
    pub(crate) const fn require_verified(&self) -> StoreResult<()> {
        if self.verified {
            Ok(())
        } else {
            Err(StoreError::Incompatible)
        }
    }

    /// # Errors
    /// Rejects any ambiguous result. Call once on explicit connection, before
    /// making this worker available for publishing, never on idle checks.
    pub fn verify_conditions(&mut self) -> StoreResult<Probe> {
        self.verified = false;
        self.multipart_verified = false;
        let key = format!("probe/{}/condition", Uuid::new_v4());
        let original = self.probe_put(&key, None, b"original")?;
        self.probe_read(&key, &original, b"original")?;
        reject(&self.probe_put(&key, None, b"duplicate"))?;
        let (a, b) = std::thread::scope(|scope| {
            let first = scope.spawn(|| self.probe_put(&key, Some(&original), b"first"));
            let second = self.probe_put(&key, Some(&original), b"second");
            Ok::<_, StoreError>((first.join().map_err(|_| StoreError::Unavailable)?, second))
        })?;
        let (winner, body): (_, &[u8]) = match (a, b) {
            (Ok(tag), Err(StoreError::Changed)) => (tag, b"first"),
            (Err(StoreError::Changed), Ok(tag)) => (tag, b"second"),
            (Err(StoreError::Denied), _) | (_, Err(StoreError::Denied)) => {
                return Err(StoreError::Denied)
            }
            _ => return Err(StoreError::Incompatible),
        };
        if original == winner {
            return Err(StoreError::Incompatible);
        }
        self.probe_read(&key, &winner, body)?;
        reject(&self.probe_put(&key, Some(&original), b"stale"))?;
        self.probe_read(&key, &winner, body)?;
        let residual =
            match self.request(Method::DELETE, &key, &[], &[("if-match", &winner)], vec![]) {
                Ok(res) if res.status() == StatusCode::NO_CONTENT => None,
                _ => Some(key),
            };
        self.verified = true;
        Ok(Probe { residual })
    }

    fn probe_put(&self, key: &str, tag: Option<&str>, value: &[u8]) -> StoreResult<String> {
        let condition = tag.map_or(("if-none-match", "*"), |t| ("if-match", t));
        let res = self.request(Method::PUT, key, &[], &[condition], value.to_vec())?;
        if res.status() != StatusCode::OK {
            return Err(StoreError::Incompatible);
        }
        etag(&res)
    }

    fn probe_read(&self, key: &str, tag: &str, value: &[u8]) -> StoreResult<()> {
        let res = self.request(Method::GET, key, &[], &[], vec![])?;
        if res.status() != StatusCode::OK || etag(&res)? != tag || bounded(res, 64)? != value {
            return Err(StoreError::Incompatible);
        }
        Ok(())
    }

    pub(crate) fn ensure_empty(&self) -> StoreResult<()> {
        let prefix = &self.endpoint.prefix;
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::BTreeSet::new();
        loop {
            let mut query = vec![("list-type", "2"), ("prefix", prefix.as_str())];
            if let Some(token) = &cursor {
                query.push(("continuation-token", token));
            }
            let res = self.request(Method::GET, "", &query, &[], vec![])?;
            let listing: Listing =
                quick_xml::de::from_reader(bounded(res, 4 * 1024 * 1024)?.as_slice())
                    .map_err(|_| StoreError::Invalid)?;
            if listing.prefix != *prefix || listing.contents.len() != listing.key_count {
                return Err(StoreError::Invalid);
            }
            for object in listing.contents {
                match object.key.strip_prefix(prefix) {
                    Some("head.json") => return Err(StoreError::Changed),
                    Some(k) if k.starts_with("probe/") => (),
                    _ => return Err(StoreError::Incompatible),
                }
            }
            match (listing.is_truncated, listing.next_continuation_token) {
                (false, None) => return Ok(()),
                (true, Some(next))
                    if !next.is_empty() && seen.len() < 1024 && seen.insert(next.clone()) =>
                {
                    cursor = Some(next);
                }
                _ => return Err(StoreError::Invalid),
            }
        }
    }
}

const fn reject(result: &StoreResult<String>) -> StoreResult<()> {
    match result {
        Err(StoreError::Changed) => Ok(()),
        Err(e) => Err(*e),
        Ok(_) => Err(StoreError::Incompatible),
    }
}
