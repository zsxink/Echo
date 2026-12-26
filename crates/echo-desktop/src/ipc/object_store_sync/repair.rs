//! Repair inspection and confirmation DTOs.

use super::status::ObjectStoreActionOutcomeDto;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStoreRepairReasonDto {
    Missing,
    Corrupt,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ObjectStoreRepairTargetDto {
    Song {
        #[serde(rename = "songId")]
        song_id: String,
    },
    Digest {
        digest: String,
        #[serde(default, rename = "byteLen")]
        byte_len: Option<u64>,
        #[serde(default)]
        reason: Option<ObjectStoreRepairReasonDto>,
    },
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreRepairFailureDto {
    pub library_id: String,
    pub generation: u64,
    pub root_version: u64,
    pub digest: String,
    pub byte_len: u64,
    pub physical_key: String,
    pub reason: ObjectStoreRepairReasonDto,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // Independent status/capability flags, not combinable modes.
pub struct ObjectStoreRepairInspectionDto {
    pub inspection_id: String,
    pub target: ObjectStoreRepairTargetDto,
    pub failure: Option<ObjectStoreRepairFailureDto>,
    pub reference_state: String,
    pub remote_state: String,
    pub local_state: String,
    pub trusted: bool,
    pub can_repair: bool,
    pub action: String,
    pub required_space_bytes: Option<u64>,
    pub permission_lost: bool,
    pub unavailable: bool,
    pub message_key: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreRepairOutcomeDto {
    pub outcome: ObjectStoreActionOutcomeDto,
    pub status: String,
    pub created: Option<bool>,
    pub message_key: String,
    pub required_space_bytes: Option<u64>,
    pub permission_lost: bool,
    pub unavailable: bool,
    pub root_version: Option<u64>,
    pub digest: String,
}
