//! Duplicate playlist-name conflict DTOs.

use super::status::ObjectStoreActionOutcomeDto;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStorePlaylistConflictDto {
    pub playlist_id: String,
    pub waiting_name: String,
    pub waiting_created_at: Option<u64>,
    pub waiting_cover_digest: Option<String>,
    pub local_name: Option<String>,
    pub local_playlist_id: Option<String>,
    pub local_created_at: Option<u64>,
    pub local_cover_digest: Option<String>,
    pub waiting_member_count: usize,
    pub deferred_member_count: usize,
    pub hidden_member_count: usize,
    pub reason: String,
    pub message_key: String,
    pub suggested_name: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStorePlaylistConflictsDto {
    pub conflicts: Vec<ObjectStorePlaylistConflictDto>,
    pub message_key: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStorePlaylistResolveDto {
    pub outcome: ObjectStoreActionOutcomeDto,
    pub playlist_id: String,
    pub applied_name: Option<String>,
    pub remaining: usize,
}
