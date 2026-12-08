//! The route authenticates a specific authorization instance.

use super::*;
use crate::protocol::APPLIED_CHECKPOINT_PATH;
use echo_core::application::ports::{AppliedCheckpointOutcome, HostAppliedCheckpointPort};
use echo_core::domain::ids::LibraryRootId;

struct Progress {
    authority: (LibraryRootId, DeviceId, [u8; 16]),
    reports: Mutex<Vec<CommitCheckpoint>>,
}

impl HostAppliedCheckpointPort for Progress {
    fn report_applied_checkpoint(
        &self,
        root: LibraryRootId,
        device: DeviceId,
        generation: [u8; 16],
        checkpoint: CommitCheckpoint,
    ) -> Result<AppliedCheckpointOutcome, Error> {
        if (root, device, generation) != self.authority {
            return Ok(AppliedCheckpointOutcome::Unauthorized);
        }
        self.reports.lock().unwrap().push(checkpoint);
        Ok(AppliedCheckpointOutcome::Accepted)
    }
}

#[tokio::test]
async fn applied_checkpoint_requires_current_session_and_exact_authorization() {
    let mut fixture = Fixture::new();
    let root = LibraryRootId::new();
    let generation = [8; 16];
    let progress = Arc::new(Progress {
        authority: (root, fixture.device, generation),
        reports: Mutex::new(Vec::new()),
    });
    fixture.state = fixture.state.with_applied_checkpoints(
        root,
        progress.clone(),
        &[(fixture.device, generation)],
    );
    let report = CheckpointDto {
        binding: fixture.state.binding,
        commit_seq: CommitSeq::from_u64(2),
        digest: [2; 32],
    };
    let body = serde_json::to_string(&report).unwrap();
    assert_error(
        fixture
            .request("POST", APPLIED_CHECKPOINT_PATH, None, body.clone())
            .await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    assert_error(
        fixture
            .request_headers(
                "POST",
                APPLIED_CHECKPOINT_PATH,
                Some(TOKEN),
                body.clone(),
                &[(crate::protocol::SESSION_PROTOCOL_HEADER, "2")],
            )
            .await,
        StatusCode::BAD_REQUEST,
        "unsupported_session_protocol",
    )
    .await;
    assert!(progress.reports.lock().unwrap().is_empty());
    assert_eq!(
        fixture
            .request("POST", APPLIED_CHECKPOINT_PATH, Some(TOKEN), body.clone())
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(progress.reports.lock().unwrap().len(), 1);

    // A stale bearer that still matches the host's memory cannot write on
    // behalf of the current authorization read by the durable adapter.
    fixture.state.peer_credentials.lock().unwrap()[0].generation = Some([9; 16]);
    assert_error(
        fixture
            .request("POST", APPLIED_CHECKPOINT_PATH, Some(TOKEN), body)
            .await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    assert_eq!(progress.reports.lock().unwrap().len(), 1);
}
