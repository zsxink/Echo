//! Physical originals and temporary upload claims share a resource namespace.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{check, ids, version, Digest, Document, ProtocolError, Result, MAX_CLAIM_BYTES};
use crate::domain::library::PortableAssetReference;

#[must_use]
pub fn blob_key(space: Uuid, hash: Digest) -> String {
    format!("blobs/{space}/b3/{:02x}/{hash}", hash.slot())
}

#[must_use]
pub fn claim_key(space: Uuid, hash: Digest) -> String {
    format!("claims/{space}/b3/{hash}")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    Audio,
    Lyrics,
    Image,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub digest: Digest,
    pub byte_len: u64,
    pub resource_space_id: Uuid,
    pub kind: ResourceKind,
    pub mime: String,
    /// All live songs using this original as audio, in UUID order.
    pub songs: Vec<Uuid>,
}

impl Resource {
    /// The space belongs to this record and may predate the current head.
    #[must_use]
    pub fn key(&self) -> String {
        blob_key(self.resource_space_id, self.digest)
    }

    pub(super) fn validate(&self) -> Result<()> {
        ids(&[self.resource_space_id])?;
        ids(&self.songs)?;
        check(
            self.songs.windows(2).all(|w| w[0] < w[1]),
            ProtocolError::Identity,
        )?;
        let asset = PortableAssetReference {
            content_hash: self.digest.to_string(),
            byte_len: self.byte_len,
            mime: self.mime.clone(),
        };
        check(
            self.byte_len > 0
                && self.mime.len() <= 128
                && asset.validate().is_ok()
                && match self.kind {
                    ResourceKind::Audio => {
                        self.mime.starts_with("audio/") && !self.songs.is_empty()
                    }
                    ResourceKind::Image => self.mime.starts_with("image/") && self.songs.is_empty(),
                    ResourceKind::Lyrics => self.mime.starts_with("text/") && self.songs.is_empty(),
                },
            ProtocolError::Record,
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "status", deny_unknown_fields)]
pub enum ClaimState {
    Held { ttl_seconds: u32 },
    Complete { key: String, etag: String },
    Abandoned {},
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub format_version: u32,
    pub library_id: Uuid,
    pub resource_space_id: Uuid,
    pub digest: Digest,
    pub byte_len: u64,
    pub writer_id: Uuid,
    pub attempt_id: Uuid,
    pub sequence: u64,
    pub state: ClaimState,
}

impl Document for Claim {
    const MAX_BYTES: usize = MAX_CLAIM_BYTES;
    fn validate(&self) -> Result<()> {
        version(self.format_version)?;
        ids(&[
            self.library_id,
            self.resource_space_id,
            self.writer_id,
            self.attempt_id,
        ])?;
        check(
            self.byte_len > 0 && self.sequence > 0,
            ProtocolError::Record,
        )?;
        match &self.state {
            ClaimState::Held { ttl_seconds } => {
                check((1..=3600).contains(ttl_seconds), ProtocolError::Record)
            }
            ClaimState::Complete { key, etag } => check(
                *key == blob_key(self.resource_space_id, self.digest)
                    && (1..=256).contains(&etag.len())
                    && etag
                        .bytes()
                        .all(|b| b.is_ascii_graphic() && !matches!(b, b'/' | b'\\' | b'?' | b'#')),
                ProtocolError::Reference,
            ),
            ClaimState::Abandoned {} => Ok(()),
        }
    }
}
