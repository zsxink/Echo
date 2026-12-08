//! Report one durable replica checkpoint per catch-up opportunity.

use echo_core::domain::sync::{CommitCheckpoint, CommitSeq};
use reqwest::{Response, StatusCode, Url};

use crate::protocol::{CheckpointDto, APPLIED_CHECKPOINT_HEADER, APPLIED_CHECKPOINT_PATH};

use super::{read_host_rejection, send_sync_request, sync_url, ClientError, LanClient};

#[derive(Default)]
pub(super) struct AppliedReports {
    endpoint: Option<Url>,
    unsupported: bool,
    confirmed: Option<CommitCheckpoint>,
}

pub(super) fn advertised(response: &Response) -> bool {
    response
        .headers()
        .get(APPLIED_CHECKPOINT_HEADER)
        .is_some_and(|value| value == "1")
}

impl LanClient {
    pub(super) fn observe_applied_reports(&self, endpoint: &Url, advertised: bool) {
        let mut reports = self
            .applied_reports
            .lock()
            .expect("applied reports poisoned");
        if advertised && reports.endpoint.as_ref() != Some(endpoint) {
            *reports = AppliedReports {
                endpoint: Some(endpoint.clone()),
                ..AppliedReports::default()
            };
        } else if !advertised && reports.unsupported && reports.endpoint.as_ref() == Some(endpoint)
        {
            // If the endpoint no longer advertises support, allow a future
            // upgrade to announce it again on a validated page.
            *reports = AppliedReports::default();
        }
    }

    /// Report a checkpoint after the caller has durably applied it. Hosts
    /// that do not advertise the optional v3 extension need no extra request.
    ///
    /// # Errors
    /// Reports transport, authorization, host rejection and response failures.
    ///
    /// # Panics
    /// Panics if another thread poisoned the applied-report cache lock.
    pub async fn report_applied_checkpoint(
        &self,
        endpoint: &Url,
        checkpoint: CommitCheckpoint,
    ) -> Result<(), ClientError> {
        let send = {
            let reports = self
                .applied_reports
                .lock()
                .expect("applied reports poisoned");
            reports.endpoint.as_ref() == Some(endpoint)
                && !reports.unsupported
                && checkpoint.sequence != CommitSeq::GENESIS
                && !reports
                    .confirmed
                    .is_some_and(|previous| previous == checkpoint)
        };
        if !send {
            return Ok(());
        }
        let url = sync_url(endpoint, APPLIED_CHECKPOINT_PATH)?;
        let response = send_sync_request(self.http.post(url).bearer_auth(&self.bearer_token).json(
            &CheckpointDto {
                binding: checkpoint.binding,
                commit_seq: checkpoint.sequence,
                digest: checkpoint.digest,
            },
        ))
        .await?;
        let unsupported = if response.status() == StatusCode::NO_CONTENT {
            false
        } else if response.status().is_success() {
            return Err(ClientError::InvalidResponseBody);
        } else {
            let (error, empty) = read_host_rejection(response).await;
            if !(empty
                && matches!(
                    &error,
                    ClientError::HostRejected(
                        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
                    )
                )
                || matches!(&error, ClientError::HostRejectedCode(StatusCode::NOT_IMPLEMENTED, code) if code == "applied_checkpoint_unsupported"))
            {
                return Err(error);
            }
            true
        };
        let mut reports = self
            .applied_reports
            .lock()
            .expect("applied reports poisoned");
        if reports.endpoint.as_ref() == Some(endpoint) {
            reports.unsupported = unsupported;
            if !unsupported {
                reports.confirmed = Some(checkpoint);
            }
        }
        drop(reports);
        Ok(())
    }
}
