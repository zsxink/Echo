//! Deletion review and resolution DTOs.

use super::status::ObjectStoreActionOutcomeDto;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreRecordSummaryDto {
    pub kind: String,
    pub object_id: String,
    pub label: String,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreDeletionReviewDto {
    pub review_id: String,
    pub key_kind: String,
    pub local_id: String,
    pub shared_id: Option<String>,
    pub state: String,
    pub observed: Vec<ObjectStoreRecordSummaryDto>,
    pub current: Vec<ObjectStoreRecordSummaryDto>,
    pub changed: bool,
    pub changed_count: usize,
    pub message_key: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreDeletionReviewsDto {
    pub reviews: Vec<ObjectStoreDeletionReviewDto>,
    pub message_key: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStoreDeletionDecisionDto {
    PublishDelete,
    KeepRemote,
    Undo,
    Reconfirm,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreDeletionResolveDto {
    pub outcome: ObjectStoreActionOutcomeDto,
    pub review: Option<ObjectStoreDeletionReviewDto>,
    pub message_key: String,
}
