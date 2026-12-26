//! Length-prefixed loopback protocol for the object-store budget benchmark.
//!
//! The client and server run in separate processes so CPU time, wakeups, peak
//! RSS and block I/O stay attributable. Metadata uses JSON; page and content
//! bodies stay raw bytes. Control frames (`reset`/`stats`/`shutdown`) are not
//! counted as object-store requests.

use echo_core::application::ports::object_store::{Condition, Start, StoreError, StoreResult};
use echo_core::domain::object_store::{Claim, Digest, Head, PageRef, ProtocolError, Resource};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use uuid::Uuid;

pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

pub const OP_HEAD: u8 = 1;
pub const OP_PUBLISH: u8 = 2;
pub const OP_PAGE: u8 = 3;
pub const OP_CREATE_PAGE: u8 = 4;
pub const OP_CONTENT_OPEN: u8 = 5;
pub const OP_CONTENT_CREATE: u8 = 6;
pub const OP_READ_CLAIM: u8 = 7;
pub const OP_CREATE_CLAIM: u8 = 8;
pub const OP_REPLACE_CLAIM: u8 = 9;
pub const OP_DELETE_CLAIM: u8 = 10;
pub const OP_HEAD_ORIGINAL: u8 = 11;
pub const OP_LIST_OBJECTS: u8 = 30;
pub const OP_HEAD_OBJECT: u8 = 31;
pub const OP_READ_OBJECT: u8 = 32;
pub const OP_DELETE_OBJECT: u8 = 33;
pub const OP_LIST_MULTIPART: u8 = 34;
pub const OP_LIST_VERSIONS: u8 = 35;
pub const OP_RESET: u8 = 20;
pub const OP_STATS: u8 = 21;
pub const OP_SHUTDOWN: u8 = 22;
pub const OP_CLEAR: u8 = 40;
pub const OP_CONFIG: u8 = 41;
pub const OP_SEED_OBJECT: u8 = 42;
pub const OP_SEED_UPLOAD: u8 = 43;
pub const OP_ARM_DROP_PUBLISH: u8 = 44;
pub const OP_SEED_VERSION: u8 = 45;

pub const STATUS_OK: u8 = 0;
pub const STATUS_MISSING: u8 = 1;
pub const STATUS_CHANGED: u8 = 2;
pub const STATUS_DENIED: u8 = 3;
pub const STATUS_UNKNOWN: u8 = 4;
pub const STATUS_UNAVAILABLE: u8 = 5;
pub const STATUS_INCOMPATIBLE: u8 = 6;
pub const STATUS_CANCELLED: u8 = 7;
pub const STATUS_INVALID: u8 = 8;
pub const STATUS_PROTOCOL_VERSION: u8 = 9;
pub const STATUS_PROTOCOL_ENCODING: u8 = 10;
pub const STATUS_PROTOCOL_CAPACITY: u8 = 11;
pub const STATUS_PROTOCOL_REFERENCE: u8 = 12;
pub const STATUS_PROTOCOL_IDENTITY: u8 = 13;
pub const STATUS_PROTOCOL_TRANSITION: u8 = 14;
pub const STATUS_PROTOCOL_RECORD: u8 = 15;
pub const STATUS_DROP: u8 = 250;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireSnapshot {
    pub head: Head,
    pub token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireObserved {
    pub claim: Claim,
    pub token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireOriginalMetadata {
    pub byte_len: u64,
    pub token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum WireCondition {
    Create,
    Match(String),
}

impl From<Condition<'_>> for WireCondition {
    fn from(condition: Condition<'_>) -> Self {
        match condition {
            Condition::Create => Self::Create,
            Condition::Match(token) => Self::Match(token.to_owned()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum WireStart {
    Beginning,
    Resume { offset: u64, token: String },
}

impl From<Start<'_>> for WireStart {
    fn from(start: Start<'_>) -> Self {
        match start {
            Start::Beginning => Self::Beginning,
            Start::Resume { offset, token } => Self::Resume {
                offset,
                token: token.to_owned(),
            },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HeadReq {
    pub known: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PublishReq {
    pub condition: WireCondition,
    pub candidate: Head,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PageReq {
    pub reference: PageRef,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContentOpenReq {
    pub resource: Resource,
    pub start: WireStart,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClaimKey {
    pub space: Uuid,
    pub digest: Digest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateClaimReq {
    pub space: Uuid,
    pub digest: Digest,
    pub claim: Claim,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplaceClaimReq {
    pub space: Uuid,
    pub digest: Digest,
    pub expected: String,
    pub claim: Claim,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeleteClaimReq {
    pub space: Uuid,
    pub digest: Digest,
    pub token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrefixReq {
    pub prefix: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KeyReq {
    pub key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReadObjectReq {
    pub key: String,
    pub limit: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeleteObjectReq {
    pub key: String,
    pub token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireRemoteObject {
    pub key: String,
    pub byte_len: u64,
    pub token: String,
    pub modified_epoch_secs: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireMultipartUpload {
    pub key: String,
    pub upload_id: String,
    pub initiated_epoch_secs: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireObjectVersion {
    pub key: String,
    pub version_id: String,
    pub is_latest: bool,
    pub delete_marker: bool,
    pub byte_len: u64,
    pub modified_epoch_secs: Option<u64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireVersioningState {
    Unknown,
    Disabled,
    Enabled,
    Suspended,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireVersionListing {
    pub state: WireVersioningState,
    pub versions: Vec<WireObjectVersion>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WireConfig {
    pub versioning: Option<bool>,
    pub deny_claim_delete: Option<bool>,
    pub drop_publish_responses: Option<u32>,
    pub publish_barrier: Option<u32>,
    pub object_epoch_secs: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireSeedObject {
    pub key: String,
    pub modified_epoch_secs: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireSeedUpload {
    pub key: String,
    pub upload_id: String,
    pub initiated_epoch_secs: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireSeedVersion {
    pub key: String,
    pub version_id: String,
    pub is_latest: bool,
    pub delete_marker: bool,
    pub byte_len: u64,
    pub modified_epoch_secs: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireArmDrop {
    pub count: u32,
}

pub fn write_frame(
    stream: &mut impl Write,
    status: u8,
    meta: &[u8],
    body: &[u8],
) -> io::Result<()> {
    let length = 1usize
        .checked_add(4)
        .and_then(|value| value.checked_add(meta.len()))
        .and_then(|value| value.checked_add(body.len()))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "frame length overflow"))?;
    let length = u32::try_from(length)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
    stream.write_all(&length.to_be_bytes())?;
    stream.write_all(&[status])?;
    let meta_len = u32::try_from(meta.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "metadata too large"))?;
    stream.write_all(&meta_len.to_be_bytes())?;
    stream.write_all(meta)?;
    stream.write_all(body)?;
    stream.flush()
}

pub type Frame = (u8, Vec<u8>, Vec<u8>);

pub fn read_frame(stream: &mut impl Read) -> io::Result<Option<Frame>> {
    let mut length = [0u8; 4];
    match stream.read_exact(&mut length) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = u32::from_be_bytes(length) as usize;
    if !(5..=MAX_FRAME_BYTES).contains(&length) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid frame length",
        ));
    }
    let mut bytes = vec![0u8; length];
    stream.read_exact(&mut bytes)?;
    let status = bytes[0];
    let mut meta_len = [0u8; 4];
    meta_len.copy_from_slice(&bytes[1..5]);
    let meta_len = u32::from_be_bytes(meta_len) as usize;
    if 5usize.saturating_add(meta_len) > bytes.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid metadata length",
        ));
    }
    let meta = bytes[5..5 + meta_len].to_vec();
    let body = bytes[5 + meta_len..].to_vec();
    Ok(Some((status, meta, body)))
}

pub fn encode<T: Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).unwrap_or_default()
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    serde_json::from_slice(bytes).map_err(|error| format!("invalid wire payload: {error}"))
}

pub const fn protocol_status(error: ProtocolError) -> u8 {
    match error {
        ProtocolError::Version => STATUS_PROTOCOL_VERSION,
        ProtocolError::Encoding => STATUS_PROTOCOL_ENCODING,
        ProtocolError::Capacity => STATUS_PROTOCOL_CAPACITY,
        ProtocolError::Reference => STATUS_PROTOCOL_REFERENCE,
        ProtocolError::Identity => STATUS_PROTOCOL_IDENTITY,
        ProtocolError::Transition => STATUS_PROTOCOL_TRANSITION,
        ProtocolError::Record => STATUS_PROTOCOL_RECORD,
    }
}

pub const fn status_for_store_error(error: StoreError) -> u8 {
    match error {
        StoreError::Missing => STATUS_MISSING,
        StoreError::Changed => STATUS_CHANGED,
        StoreError::Denied => STATUS_DENIED,
        StoreError::Unknown => STATUS_UNKNOWN,
        StoreError::Unavailable => STATUS_UNAVAILABLE,
        StoreError::Incompatible => STATUS_INCOMPATIBLE,
        StoreError::Cancelled => STATUS_CANCELLED,
        StoreError::Invalid => STATUS_INVALID,
        StoreError::Protocol(error) => protocol_status(error),
    }
}

pub const fn store_error_from_status(status: u8) -> StoreResult<()> {
    match status {
        STATUS_OK => Ok(()),
        STATUS_MISSING => Err(StoreError::Missing),
        STATUS_CHANGED => Err(StoreError::Changed),
        STATUS_DENIED => Err(StoreError::Denied),
        STATUS_UNKNOWN => Err(StoreError::Unknown),
        STATUS_INCOMPATIBLE => Err(StoreError::Incompatible),
        STATUS_CANCELLED => Err(StoreError::Cancelled),
        STATUS_INVALID => Err(StoreError::Invalid),
        STATUS_PROTOCOL_VERSION => Err(StoreError::Protocol(ProtocolError::Version)),
        STATUS_PROTOCOL_ENCODING => Err(StoreError::Protocol(ProtocolError::Encoding)),
        STATUS_PROTOCOL_CAPACITY => Err(StoreError::Protocol(ProtocolError::Capacity)),
        STATUS_PROTOCOL_REFERENCE => Err(StoreError::Protocol(ProtocolError::Reference)),
        STATUS_PROTOCOL_IDENTITY => Err(StoreError::Protocol(ProtocolError::Identity)),
        STATUS_PROTOCOL_TRANSITION => Err(StoreError::Protocol(ProtocolError::Transition)),
        STATUS_PROTOCOL_RECORD => Err(StoreError::Protocol(ProtocolError::Record)),
        _ => Err(StoreError::Unavailable),
    }
}
