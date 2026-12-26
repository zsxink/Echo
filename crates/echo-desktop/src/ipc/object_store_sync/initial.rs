//! Initial first-publication scope DTOs.

use super::status::{
    ObjectStoreActionOutcomeDto, ObjectStoreRecoveryModeDto, ObjectStoreStaleReasonDto,
};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreInitialStatusDto {
    pub scope_version: u64,
    pub covered_through: u64,
    pub published_songs: usize,
    pub pending_songs: usize,
    pub paused_songs: usize,
    pub deferred_new: usize,
    pub pending_dependents: usize,
    pub complete: bool,
    pub remote_version: u64,
    pub mode: String,
    pub confirmed_batches: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreInitialScopeChangeDto {
    pub kind: String,
    pub local_song_id: String,
    pub old_digest: String,
    pub new_digest: Option<String>,
    pub published: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreInitialDependencyDto {
    pub key: String,
    pub song_id: Option<String>,
    pub label: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreOriginalRecoveryDto {
    pub original_device_available: bool,
    pub can_take_over: bool,
    pub mode: ObjectStoreRecoveryModeDto,
    pub title_key: String,
    pub explanation_key: String,
    pub recovery_hint_key: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreInitialScopeDto {
    pub status: ObjectStoreInitialStatusDto,
    pub changes: Vec<ObjectStoreInitialScopeChangeDto>,
    pub dependents: Vec<ObjectStoreInitialDependencyDto>,
    pub deferred_new: usize,
    pub unreadable: Vec<String>,
    pub preview_id: Option<String>,
    pub scope_version: u64,
    pub stale: bool,
    pub stale_reason: Option<ObjectStoreStaleReasonDto>,
    pub original_recovery: ObjectStoreOriginalRecoveryDto,
    pub message_key: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreInitialScopeConfirmDto {
    pub outcome: ObjectStoreActionOutcomeDto,
    pub status: ObjectStoreInitialStatusDto,
    pub scope_version: u64,
    pub complete: bool,
}
