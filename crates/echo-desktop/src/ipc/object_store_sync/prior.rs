//! Prior-writer conflict DTOs.

use super::status::ObjectStoreActionOutcomeDto;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStorePriorWriterTerminalDto {
    pub result: String,
    pub batch_id: u64,
    pub result_version: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStorePriorWriterDifferenceDto {
    pub kind: String,
    pub object_id: Option<String>,
    pub local_value: Option<String>,
    pub remote_value: Option<String>,
    pub summary: String,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStorePriorWriterDto {
    pub writer_id: String,
    pub pending: bool,
    pub retained_pending_operations: usize,
    pub frozen_batch_id: Option<u64>,
    pub terminal: Option<ObjectStorePriorWriterTerminalDto>,
    pub accepted: bool,
    pub differences: Vec<ObjectStorePriorWriterDifferenceDto>,
    pub message_key: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStorePriorWritersDto {
    pub writers: Vec<ObjectStorePriorWriterDto>,
    pub message_key: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStorePriorWriterDecisionDto {
    AcceptCurrent,
    SubmitNewEdit,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStorePriorWriterResolveDto {
    pub outcome: ObjectStoreActionOutcomeDto,
    pub writer_id: String,
    pub accepted: bool,
    pub message_key: String,
}
