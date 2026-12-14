//! The optional applied-checkpoint request stays behind a v3 capability hint.

use super::{json_response, mutation, scripted_host, Exchange};
use crate::client::{apply::hex_digest, tests::decode_hex, ClientError, LanClient};
use crate::protocol::{CheckpointDto, CommitPageDto, APPLIED_CHECKPOINT_HEADER};
use echo_core::domain::sync::{CommitCheckpoint, CommitSeq};
use reqwest::StatusCode;
use std::time::Duration;

fn checkpoint() -> CommitCheckpoint {
    CommitCheckpoint {
        binding: mutation().binding,
        sequence: CommitSeq::from_u64(1),
        digest: [17; 32],
    }
}

fn pull(checkpoint: CommitCheckpoint, advertised: bool) -> Exchange {
    let mut response = json_response(&CommitPageDto {
        binding: checkpoint.binding,
        anchor_sequence: checkpoint.sequence,
        anchor_digest: checkpoint.digest,
        entries: vec![],
    });
    if advertised {
        let header = format!("{APPLIED_CHECKPOINT_HEADER}: 1\r\n");
        let first_header = response.iter().position(|byte| *byte == b'\n').unwrap() + 1;
        response.splice(first_header..first_header, header.bytes());
    }
    Exchange {
        method_path: format!(
            "GET /v1/commits?after=1&previous_digest={}&limit=1",
            hex_digest(&checkpoint.digest),
        ),
        binding: None,
        body: vec![],
        response: Some(response),
    }
}

fn report(checkpoint: CommitCheckpoint, status: &str, body: &str) -> Exchange {
    Exchange {
        method_path: "POST /v1/commits/applied".to_owned(),
        binding: None,
        body: serde_json::to_vec(&CheckpointDto {
            binding: checkpoint.binding,
            commit_seq: checkpoint.sequence,
            digest: checkpoint.digest,
        }).unwrap(),
        response: Some(format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ).into_bytes()),
    }
}

async fn read(client: &LanClient, endpoint: &reqwest::Url, checkpoint: CommitCheckpoint) {
    client
        .pull_commits(endpoint, 1, checkpoint.digest, 1, Duration::ZERO)
        .await
        .unwrap();
}

fn client() -> LanClient {
    LanClient::new(&decode_hex(super::CERTIFICATE), "paired-test-token".into()).unwrap()
}

#[tokio::test]
async fn old_session_hosts_do_not_receive_a_v3_applied_checkpoint() {
    let checkpoint = checkpoint();
    let (endpoint, worker) = scripted_host(vec![pull(checkpoint, false)]);
    let client = client();
    read(&client, &endpoint, checkpoint).await;
    client
        .report_applied_checkpoint(&endpoint, checkpoint)
        .await
        .unwrap();
    worker.join().unwrap();
}

#[tokio::test]
async fn report_is_retried_after_rejection_but_success_and_unsupported_are_remembered() {
    let checkpoint = checkpoint();
    let (endpoint, worker) = scripted_host(vec![
        pull(checkpoint, true),
        report(
            checkpoint,
            "401 Unauthorized",
            r#"{"error":"unauthorized"}"#,
        ),
        report(checkpoint, "204 No Content", ""),
    ]);
    let client = client();
    read(&client, &endpoint, checkpoint).await;
    let error = client
        .report_applied_checkpoint(&endpoint, checkpoint)
        .await
        .unwrap_err();
    assert!(
        matches!(error, ClientError::HostRejectedCode(StatusCode::UNAUTHORIZED, reason) if reason == "unauthorized")
    );
    client
        .report_applied_checkpoint(&endpoint, checkpoint)
        .await
        .unwrap();
    client
        .report_applied_checkpoint(&endpoint, checkpoint)
        .await
        .unwrap();
    worker.join().unwrap();

    let (endpoint, worker) = scripted_host(vec![
        pull(checkpoint, true),
        report(checkpoint, "404 Not Found", ""),
    ]);
    read(&client, &endpoint, checkpoint).await;
    client
        .report_applied_checkpoint(&endpoint, checkpoint)
        .await
        .unwrap();
    client
        .report_applied_checkpoint(&endpoint, checkpoint)
        .await
        .unwrap();
    worker.join().unwrap();
}
