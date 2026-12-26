//! Remote inventory and cleanup DTOs.

use super::status::{ObjectStoreActionOutcomeDto, ObjectStoreFailureDto};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreSpaceAmountDto {
    pub objects: usize,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreInventoryRootDto {
    pub library_id: String,
    pub generation: u64,
    pub version: u64,
    pub publish_id: String,
    pub resource_space_id: String,
    pub mode: String,
    pub maintenance_task_id: Option<String>,
    pub maintenance_purpose: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreLocalUsageDto {
    pub effective: ObjectStoreSpaceAmountDto,
    pub protected: ObjectStoreSpaceAmountDto,
    pub reclaimable: ObjectStoreSpaceAmountDto,
    pub unknown: ObjectStoreSpaceAmountDto,
    pub trash: ObjectStoreSpaceAmountDto,
    pub pending_conflicts: usize,
    pub complete: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreOrphanDto {
    pub key: String,
    pub kind: String,
    pub bytes: u64,
    pub category: String,
    pub protection: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreCleanupCandidateDto {
    pub key: String,
    pub kind: String,
    pub byte_len: u64,
    pub modified_epoch_secs: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreUnknownObjectDto {
    pub key: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreClaimsUsageDto {
    pub held: usize,
    pub complete: usize,
    pub abandoned: usize,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreMultipartUsageDto {
    pub uploads: Option<usize>,
    pub bytes: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreVersionUsageDto {
    pub state: String,
    pub entries: Option<ObjectStoreSpaceAmountDto>,
    pub history: Option<ObjectStoreSpaceAmountDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreSpaceCostsDto {
    pub incomplete_multipart: ObjectStoreMultipartUsageDto,
    pub claims: ObjectStoreClaimsUsageDto,
    pub historical_pages: ObjectStoreSpaceAmountDto,
    pub old_originals: ObjectStoreSpaceAmountDto,
    pub probes: ObjectStoreSpaceAmountDto,
    pub bucket_versions: ObjectStoreVersionUsageDto,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStorePhysicalUsageDto {
    pub visible_logical_bytes: Option<u64>,
    pub historical_version_bytes: Option<u64>,
    pub incomplete_multipart_bytes: Option<u64>,
    pub total_physical_bytes: Option<u64>,
    pub versioning: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreRemoteInventoryDto {
    pub effective: ObjectStoreSpaceAmountDto,
    pub protected: ObjectStoreSpaceAmountDto,
    pub reclaimable: ObjectStoreSpaceAmountDto,
    pub unknown: ObjectStoreSpaceAmountDto,
    pub orphans: Vec<ObjectStoreOrphanDto>,
    pub candidates: Vec<ObjectStoreCleanupCandidateDto>,
    pub unknown_keys: Vec<ObjectStoreUnknownObjectDto>,
    pub costs: ObjectStoreSpaceCostsDto,
    pub physical: ObjectStorePhysicalUsageDto,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreInventoryDto {
    pub preview_id: String,
    pub complete: bool,
    pub failure: Option<ObjectStoreFailureDto>,
    pub root: ObjectStoreInventoryRootDto,
    pub local: Option<ObjectStoreLocalUsageDto>,
    pub remote: ObjectStoreRemoteInventoryDto,
    pub limitations: Vec<String>,
    pub cleanup_available: bool,
    pub unsupported_reason: Option<String>,
    pub message_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ObjectStoreCleanupSelectionDto {
    AllReclaimable,
    Keys { keys: Vec<String> },
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreIssuedDeleteDto {
    pub key: String,
    pub result: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // Independent status/capability flags, not combinable modes.
pub struct ObjectStoreCleanupReportDto {
    pub outcome: ObjectStoreActionOutcomeDto,
    pub task_id: Option<String>,
    pub issued: Vec<ObjectStoreIssuedDeleteDto>,
    pub pending: Vec<String>,
    pub remaining: Vec<String>,
    pub stop: Option<String>,
    pub released: bool,
    pub recovery_required: bool,
    pub root_changed: bool,
    pub generation_changed: bool,
    pub message_key: String,
}
