//! Optional durable progress acknowledgements for authenticated replicas.

use axum::body::Body;
use axum::extract::{rejection::JsonRejection, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use echo_core::application::ports::{AppliedCheckpointOutcome, HostAppliedCheckpointPort};
use echo_core::domain::ids::LibraryRootId;
use echo_core::domain::sync::{CommitCheckpoint, DeviceId};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::protocol::{CheckpointDto, APPLIED_CHECKPOINT_HEADER};

use super::{allow_request, api_error, HostApiState};

#[derive(Clone)]
pub(super) struct AppliedCheckpoints {
    root: LibraryRootId,
    storage: Arc<dyn HostAppliedCheckpointPort>,
}

impl HostApiState {
    /// Enable applied-checkpoint reports for the root bound to this running host.
    /// Each initial authorization must belong to the same token supplied at startup.
    ///
    /// # Panics
    /// Panics if another thread poisoned the active credential lock.
    #[must_use]
    pub fn with_applied_checkpoints(
        mut self,
        root: LibraryRootId,
        storage: Arc<dyn HostAppliedCheckpointPort>,
        authorizations: &[(DeviceId, [u8; 16])],
    ) -> Self {
        let mut credentials = self
            .peer_credentials
            .lock()
            .expect("peer credentials poisoned")
            .clone();
        for credential in &mut credentials {
            credential.generation = authorizations
                .iter()
                .find(|(device, _)| *device == credential.device)
                .map(|(_, generation)| *generation);
        }
        self.peer_credentials = Arc::new(std::sync::Mutex::new(credentials));
        self.applied_checkpoints = Some(AppliedCheckpoints { root, storage });
        self
    }
}

pub(super) async fn advertise(
    State(state): State<HostApiState>,
    request: Request,
    next: Next,
) -> Response<Body> {
    let advertise = state.applied_checkpoints.is_some()
        && matches!(request.uri().path(), "/v1/commits" | "/v1/snapshots");
    let mut response = next.run(request).await;
    if advertise && response.status().is_success() {
        response
            .headers_mut()
            .insert(APPLIED_CHECKPOINT_HEADER, HeaderValue::from_static("1"));
    }
    response
}

pub(super) async fn report(
    State(state): State<HostApiState>,
    headers: HeaderMap,
    body: Result<Json<CheckpointDto>, JsonRejection>,
) -> Response<Body> {
    let Some(progress) = state.applied_checkpoints.as_ref() else {
        return api_error(
            StatusCode::NOT_IMPLEMENTED,
            "applied_checkpoint_unsupported",
        );
    };
    let Some(credential) = state.authenticated_credential(&headers) else {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let Some(generation) = credential.generation else {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    if !state.active.load(Ordering::Acquire) {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if !allow_request(&state, credential.device) {
        return api_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
    let Ok(Json(report)) = body else {
        return api_error(StatusCode::BAD_REQUEST, "invalid_applied_checkpoint");
    };
    if report.binding != state.binding {
        return api_error(StatusCode::CONFLICT, "library_binding_mismatch");
    }
    let checkpoint = CommitCheckpoint {
        binding: report.binding,
        sequence: report.commit_seq,
        digest: report.digest,
    };
    let root = progress.root;
    let storage = Arc::clone(&progress.storage);
    let result = tokio::task::spawn_blocking(move || {
        storage.report_applied_checkpoint(root, credential.device, generation, checkpoint)
    })
    .await;
    match result {
        Ok(Ok(AppliedCheckpointOutcome::Accepted)) => StatusCode::NO_CONTENT.into_response(),
        Ok(Ok(AppliedCheckpointOutcome::Unauthorized)) => {
            api_error(StatusCode::UNAUTHORIZED, "unauthorized")
        }
        Ok(Ok(AppliedCheckpointOutcome::InvalidCheckpoint)) => {
            api_error(StatusCode::CONFLICT, "invalid_applied_checkpoint")
        }
        _ => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "applied_checkpoint_unavailable",
        ),
    }
}
