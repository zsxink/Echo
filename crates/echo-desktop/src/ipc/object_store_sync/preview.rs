//! Merge preview, conflict and confirmation DTOs.

use super::status::{
    ObjectStoreActionOutcomeDto, ObjectStoreAmountDto, ObjectStoreMappingStatusDto,
    ObjectStorePathResolutionDto, ObjectStoreStaleReasonDto,
};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStorePreviewConflictDto {
    pub kind: String,
    pub message_key: String,
    pub blocking: bool,
    pub digest: Option<String>,
    pub path: Option<String>,
    pub local_ids: Vec<String>,
    pub shared_ids: Vec<String>,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreMappingOptionDto {
    pub shared_song_id: String,
    pub title: Option<String>,
    pub digest: Option<String>,
    pub exists_locally: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreMappingCandidateDto {
    pub local_song_id: String,
    pub title: Option<String>,
    pub digest: Option<String>,
    pub status: ObjectStoreMappingStatusDto,
    pub candidates: Vec<ObjectStoreMappingOptionDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStorePathCollisionDto {
    pub path: String,
    pub local_song_id: Option<String>,
    pub remote_song_id: String,
    pub resolution: ObjectStorePathResolutionDto,
    pub suggested_path: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreSpaceDto {
    pub available_bytes: Option<u64>,
    pub required_bytes: u64,
    pub gap_bytes: u64,
    pub fits: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // Independent status/capability flags, not combinable modes.
pub struct ObjectStoreMergePreviewDto {
    pub preview_id: String,
    pub reuse: ObjectStoreAmountDto,
    pub upload: ObjectStoreAmountDto,
    pub download: ObjectStoreAmountDto,
    pub pending_review: usize,
    pub conflicts: Vec<ObjectStorePreviewConflictDto>,
    pub space: ObjectStoreSpaceDto,
    pub remote_version: u64,
    pub remote_generation: u64,
    pub initial_complete: bool,
    pub awaiting_initial_completion: bool,
    pub has_existing_local_songs: bool,
    pub mapping_candidates: Vec<ObjectStoreMappingCandidateDto>,
    pub path_collisions: Vec<ObjectStorePathCollisionDto>,
    pub stale: bool,
    pub stale_reason: Option<ObjectStoreStaleReasonDto>,
    pub message_key: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreMergeConfirmDto {
    pub outcome: ObjectStoreActionOutcomeDto,
    pub version: Option<u64>,
    pub reused: ObjectStoreAmountDto,
    pub uploaded: ObjectStoreAmountDto,
    pub downloaded: ObjectStoreAmountDto,
    pub links: usize,
    pub mapped: usize,
    pub missing_count: usize,
    pub pending_count: usize,
    pub complete: bool,
}
