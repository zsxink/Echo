//! Local/remote identity conflict resolution DTOs.

use super::preview::ObjectStoreMappingOptionDto;
use super::status::{ObjectStoreActionOutcomeDto, ObjectStoreMappingStatusDto};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreIdentityConflictDto {
    pub local_song_id: String,
    pub title: Option<String>,
    pub digest: Option<String>,
    pub status: ObjectStoreMappingStatusDto,
    pub candidates: Vec<ObjectStoreMappingOptionDto>,
    pub suggested_shared_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreIdentityConflictsDto {
    pub preview_id: String,
    pub items: Vec<ObjectStoreIdentityConflictDto>,
    pub total_songs: usize,
    pub complete: bool,
    pub message_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectStoreIdentityChoiceDto {
    pub kind: String,
    pub local_song_id: String,
    #[serde(default)]
    pub shared_song_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreIdentityResolveDto {
    pub outcome: ObjectStoreActionOutcomeDto,
    pub resolved: usize,
    pub remaining: usize,
}
