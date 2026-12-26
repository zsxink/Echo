//! Native IPC request payloads for object-store sync commands.

use super::deletion::ObjectStoreDeletionDecisionDto;
use super::identity::ObjectStoreIdentityChoiceDto;
use super::inventory::ObjectStoreCleanupSelectionDto;
use super::prior::ObjectStorePriorWriterDecisionDto;
use super::status::{ObjectStoreAddressingDto, ObjectStoreProvenanceDto};
use serde::{Deserialize, Serialize};

/// Native credential provisioning request. Never serializable and never logged.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectStoreConfigureRequest {
    pub origin: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub addressing: ObjectStoreAddressingDto,
    pub sync_access_key_id: String,
    pub sync_secret_access_key: String,
    #[serde(default)]
    pub maintenance_access_key_id: Option<String>,
    #[serde(default)]
    pub maintenance_secret_access_key: Option<String>,
    #[serde(default)]
    pub enable: Option<bool>,
}

/// Native preview request. Capacity is supplied by the caller or computed.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectStorePreviewRequest {
    #[serde(default)]
    pub provenance: Option<ObjectStoreProvenanceDto>,
    #[serde(default)]
    pub available_bytes: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectStorePreviewConfirmRequest {
    pub preview_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectStorePreviewCancelRequest {
    pub preview_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectStoreInitialScopeConfirmRequest {
    pub preview_id: String,
    pub scope_version: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectStoreIdentityResolveRequest {
    pub preview_id: String,
    pub choices: Vec<ObjectStoreIdentityChoiceDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectStorePlaylistRenameRequest {
    pub playlist_id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectStoreDeletionResolveRequest {
    pub review_id: String,
    pub decision: ObjectStoreDeletionDecisionDto,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectStorePriorWriterResolveRequest {
    pub writer_id: String,
    pub decision: ObjectStorePriorWriterDecisionDto,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectStoreRepairConfirmRequest {
    pub inspection_id: String,
    pub confirm: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectStoreCleanupRequest {
    pub preview_id: String,
    pub selection: ObjectStoreCleanupSelectionDto,
    pub confirm: bool,
}
