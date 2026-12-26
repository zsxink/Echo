//! Use the real signed HTTPS client, with deterministic faults at the wire.
#[path = "support/upload_server.rs"]
mod upload_server;

use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::application::read_accounting::ReadStage;
use echo_core::domain::object_store::{Digest, Resource, ResourceKind};
use echo_object_store::{S3Client, UploadCheckpoint, UploadControl, UploadOutcome, UploadPolicy};
use std::fs;
use tempfile::NamedTempFile;
use upload_server::{Action, Request, Server};
use uuid::Uuid;

const PART: usize = 5 * 1024 * 1024;
const MULTI: UploadPolicy = UploadPolicy {
    single_put_limit: 0,
    part_size: PART,
};

#[derive(Default)]
struct Control {
    saved: Option<Vec<u8>>,
    indexed: Option<Resource>,
    stop: Option<StoreError>,
    stop_after_part: Option<StoreError>,
}

impl UploadControl for Control {
    fn trusted_resource(&self) -> Option<&Resource> {
        self.indexed.as_ref()
    }

    fn check(&mut self) -> StoreResult<()> {
        self.stop.map_or(Ok(()), Err)
    }

    fn load(&mut self) -> StoreResult<Option<UploadCheckpoint>> {
        Ok(self
            .saved
            .as_ref()
            .map(|s| serde_json::from_slice(s).unwrap()))
    }

    fn replace(&mut self, saved: Option<&UploadCheckpoint>) -> StoreResult<()> {
        if saved.is_some_and(|s| {
            serde_json::to_value(s).unwrap()["parts"]
                .as_array()
                .unwrap()
                .len()
                == 1
        }) {
            self.stop = self.stop_after_part.take();
        }
        self.saved = saved.map(|s| serde_json::to_vec(s).unwrap());
        Ok(())
    }
}

fn client() -> (Server, S3Client) {
    let server = Server::new();
    let mut client = server.client();
    client.verify_transfer_contract(&server.cleanup()).unwrap();
    server.reset_log();
    (server, client)
}

fn fresh_client() -> (Server, S3Client) {
    client()
}

fn original(bytes: &[u8]) -> (NamedTempFile, Resource) {
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), bytes).unwrap();
    let resource = Resource {
        digest: Digest::of(bytes),
        byte_len: bytes.len() as u64,
        resource_space_id: Uuid::new_v4(),
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![Uuid::new_v4()],
    };
    (file, resource)
}

fn completion(request: &Request) -> bool {
    request.method == "POST" && request.query.contains_key("uploadId")
}

#[test]
fn catalog_hits_skip_io_and_loose_objects_require_verified_bytes() {
    let (server, client) = client();
    let (file, item) = original(b"music");
    let mut state = Control {
        indexed: Some(item.clone()),
        ..Control::default()
    };
    let policy = UploadPolicy::default();
    assert_eq!(
        client.upload_file(
            &item,
            &file.path().with_extension("missing"),
            policy,
            &mut state
        ),
        Ok(UploadOutcome::Indexed)
    );
    assert!(server.requests().is_empty());
    state.indexed = None;
    server.seed(&item.key(), b"music");
    assert!(matches!(
        client.upload_file(&item, file.path(), policy, &mut state),
        Ok(UploadOutcome::Verified { .. })
    ));
    server.seed(&item.key(), b"other");
    assert_eq!(
        client.upload_file(&item, file.path(), policy, &mut state),
        Err(StoreError::Invalid)
    );
    assert!(server.requests().iter().all(|r| r.method == "GET"));
}

#[test]
fn single_put_validates_before_sending_and_never_overwrites_a_winner() {
    let (server, client) = client();
    let mut state = Control::default();
    let (file, item) = original(b"music");
    let policy = UploadPolicy {
        single_put_limit: item.byte_len,
        ..MULTI
    };
    fs::write(file.path(), b"other").unwrap();
    assert_eq!(
        client.upload_file(&item, file.path(), policy, &mut state),
        Err(StoreError::Changed)
    );
    assert!(server.requests().iter().all(|r| r.method == "GET"));
    fs::write(file.path(), b"music").unwrap();
    server.intercept(|r| {
        if r.method == "PUT" {
            Action::Race(b"music".to_vec())
        } else {
            Action::Pass
        }
    });
    client
        .upload_file(&item, file.path(), policy, &mut state)
        .unwrap();
    assert_eq!(server.get(&item.key()).unwrap(), b"music");
    let log = server.requests();
    let put = log.iter().find(|r| r.method == "PUT").unwrap();
    assert_eq!(put.headers["if-none-match"], "*");
    assert_eq!(put.len, 5);
    assert_eq!(log.last().unwrap().method, "GET");
}

#[test]
fn ordinary_condition_probe_does_not_authorize_multipart() {
    let server = Server::new();
    let mut client = server.client();
    let (file, item) = original(b"test");
    client.verify_conditions().unwrap();
    server.reset_log();
    let mut state = Control::default();
    assert_eq!(
        client.upload_file(&item, file.path(), MULTI, &mut state),
        Err(StoreError::Incompatible)
    );
    assert_eq!(server.active_uploads(), 0);
    client.verify_multipart_conditions().unwrap();
    client
        .upload_file(&item, file.path(), MULTI, &mut state)
        .unwrap();
    assert_eq!(server.get(&item.key()).unwrap(), b"test");
}

#[test]
fn losing_a_part_reply_replays_only_that_part_after_confirming_the_prefix() {
    let (server, client) = client();
    let bytes = vec![72; PART + 11];
    let (file, item) = original(&bytes);
    let mut state = Control::default();
    server.intercept(|r| {
        if r.query.get("partNumber").is_some_and(|n| n == "2") {
            Action::LoseResponse
        } else {
            Action::Pass
        }
    });
    assert_eq!(
        client.upload_file(&item, file.path(), MULTI, &mut state),
        Err(StoreError::Unknown)
    );
    assert_eq!(server.active_uploads(), 1);
    assert!(state.saved.is_some());
    server.reset_log();
    server.intercept(|_| Action::Pass);
    client
        .upload_file(&item, file.path(), MULTI, &mut state)
        .unwrap();
    let log = server.requests();
    assert!(log
        .iter()
        .any(|r| r.method == "GET" && r.query.contains_key("uploadId")));
    let puts: Vec<_> = log
        .iter()
        .filter(|r| r.method == "PUT")
        .map(|r| (r.query["partNumber"].as_str(), r.len))
        .collect();
    assert_eq!(puts, [("2", 11)]);
    assert_eq!(
        log.iter().find(|r| completion(r)).unwrap().headers["if-none-match"],
        "*"
    );
    assert_eq!(server.active_uploads(), 0);
    assert_eq!(server.get(&item.key()).unwrap(), bytes);
    assert!(state.saved.is_none());
}

#[test]
fn lost_final_responses_are_verified_without_resending_bytes() {
    let (server, client) = client();
    for policy in [UploadPolicy::default(), MULTI] {
        let (file, item) = original(b"result");
        server.reset_log();
        server.intercept(|r| {
            if completion(r) || (r.method == "PUT" && r.query.is_empty()) {
                Action::LoseResponse
            } else {
                Action::Pass
            }
        });
        let mut state = Control::default();
        client
            .upload_file(&item, file.path(), policy, &mut state)
            .unwrap();
        assert_eq!(
            server
                .requests()
                .iter()
                .filter(|r| r.method == "PUT")
                .count(),
            1
        );
        assert_eq!(server.get(&item.key()).unwrap(), b"result");
        assert!(state.saved.is_none());
    }
}

#[test]
fn conditional_completion_verifies_the_winner_and_aborts_only_our_attempt() {
    let (server, client) = client();
    for winner in [b"right", b"wrong"] {
        let (file, item) = original(b"right");
        server.reset_log();
        server.intercept(move |r| {
            if completion(r) {
                Action::Race(winner.to_vec())
            } else {
                Action::Pass
            }
        });
        let mut state = Control::default();
        let result = client.upload_file(&item, file.path(), MULTI, &mut state);
        if winner == b"right" {
            result.unwrap();
        } else {
            assert_eq!(result, Err(StoreError::Invalid));
        }
        assert_eq!(server.get(&item.key()).unwrap(), winner);
        assert_eq!(server.active_uploads(), 0);
        assert!(state.saved.is_none());
        let log = server.requests();
        let complete = log.iter().find(|r| completion(r)).unwrap();
        assert_eq!(complete.headers["if-none-match"], "*");
        assert_eq!(log.last().unwrap().method, "DELETE");
        assert_eq!(log.last().unwrap().query, complete.query);
    }
}

#[test]
fn cancellation_or_lost_claim_prevents_completion_and_cleans_only_our_upload() {
    let (server, client) = client();
    for stop in [StoreError::Cancelled, StoreError::Changed] {
        let (file, item) = original(b"complete");
        server.reset_log();
        let mut state = Control {
            stop_after_part: Some(stop),
            ..Control::default()
        };
        assert_eq!(
            client.upload_file(&item, file.path(), MULTI, &mut state),
            Err(stop)
        );
        assert_eq!(server.active_uploads(), 0);
        assert!(server.get(&item.key()).is_none());
        assert!(state.saved.is_none());
        assert!(!server.requests().iter().any(completion));
    }
}

#[test]
fn revoked_access_preserves_progress_and_expiration_can_be_retried() {
    let (server, client) = client();
    let (file, item) = original(b"private");
    let mut state = Control::default();
    server.intercept(|r| {
        if completion(r) || r.method == "DELETE" {
            Action::Status(403)
        } else {
            Action::Pass
        }
    });
    assert_eq!(
        client.upload_file(&item, file.path(), MULTI, &mut state),
        Err(StoreError::Denied)
    );
    assert!(completion(server.requests().last().unwrap()));
    assert_eq!(server.active_uploads(), 1);
    assert!(state.saved.is_some());
    let other = Resource {
        resource_space_id: Uuid::new_v4(),
        ..item.clone()
    };
    server.reset_log();
    assert_eq!(
        client.abort_file_upload(&other, &mut state),
        Err(StoreError::Invalid)
    );
    assert!(server.requests().is_empty());
    assert_eq!(
        client.abort_file_upload(&item, &mut state),
        Err(StoreError::Denied)
    );
    assert_eq!(server.requests().len(), 1);
    assert!(state.saved.is_some());
    server.intercept(|_| Action::Pass);
    client.abort_file_upload(&item, &mut state).unwrap();
    assert_eq!(server.active_uploads(), 0);
    assert!(state.saved.is_none());
}

#[test]
fn replacing_the_path_or_changing_the_original_stops_publication() {
    let (server, client) = client();
    for policy in [UploadPolicy::default(), MULTI] {
        let (file, item) = original(b"first");
        let path = file.path().to_owned();
        server.reset_log();
        server.intercept(move |r| {
            if (policy.single_put_limit != 0 && r.method == "GET")
                || (policy.single_put_limit == 0 && r.method == "PUT")
            {
                let replacement = NamedTempFile::new_in(path.parent().unwrap()).unwrap();
                fs::write(replacement.path(), b"first").unwrap();
                replacement.persist(&path).unwrap();
            }
            Action::Pass
        });
        let mut state = Control::default();
        assert_eq!(
            client.upload_file(&item, file.path(), policy, &mut state),
            Err(StoreError::Changed)
        );
        assert!(server.get(&item.key()).is_none());
        assert_eq!(server.active_uploads(), 0);
        assert!(!server.requests().iter().any(completion));
    }
}

#[test]
fn damaged_source_or_checkpoint_never_completes_a_mixed_original() {
    let (server, client) = client();
    for damage in ["file", "prefix", "receipt", "cursor"] {
        let (file, item) = original(b"first");
        let mut state = Control {
            stop_after_part: Some(StoreError::Unavailable),
            ..Control::default()
        };
        server.intercept(|_| Action::Pass);
        assert_eq!(
            client.upload_file(&item, file.path(), MULTI, &mut state),
            Err(StoreError::Unavailable)
        );
        state.stop = None;
        let mut saved: serde_json::Value =
            serde_json::from_slice(state.saved.as_ref().unwrap()).unwrap();
        match damage {
            "file" => fs::write(file.path(), b"later").unwrap(),
            "prefix" => saved["parts"][0]["digest"] = Digest::of(b"later").to_string().into(),
            "receipt" => saved["parts"][0]["tag"] = "\"stale\"".into(),
            _ => server.intercept(|r| {
                if r.method=="GET" && r.query.contains_key("uploadId") {
                    Action::Reply(200, format!("<ListPartsResult><Key>scope/{}</Key><UploadId>{}</UploadId><PartNumberMarker>0</PartNumberMarker><NextPartNumberMarker>0</NextPartNumberMarker><IsTruncated>true</IsTruncated></ListPartsResult>",r.key,r.query["uploadId"]))
                } else {Action::Pass}
            }),
        }
        state.saved = Some(serde_json::to_vec(&saved).unwrap());
        server.reset_log();
        assert!(matches!(
            client.upload_file(&item, file.path(), MULTI, &mut state),
            Err(StoreError::Changed | StoreError::Invalid)
        ));
        assert!(server.get(&item.key()).is_none());
        assert_eq!(server.active_uploads(), 0);
        assert!(!server
            .requests()
            .iter()
            .any(|r| completion(r) || r.method == "PUT"));
    }
}

#[test]
fn wrong_full_digest_and_embedded_completion_errors_cannot_publish() {
    let (server, client) = client();
    let (file, item) = original(b"first");
    let mut state = Control::default();
    fs::write(file.path(), b"later").unwrap();
    assert_eq!(
        client.upload_file(&item, file.path(), MULTI, &mut state),
        Err(StoreError::Changed)
    );
    assert!(!server.requests().iter().any(completion));
    assert_eq!(server.active_uploads(), 0);
    fs::write(file.path(), b"first").unwrap();
    server.intercept(|r| {
        if completion(r) {
            Action::Reply(
                200,
                "<Error><Code>InternalError</Code><ETag>\"fake\"</ETag></Error>".into(),
            )
        } else {
            Action::Pass
        }
    });
    assert_eq!(
        client.upload_file(&item, file.path(), MULTI, &mut state),
        Err(StoreError::Unknown)
    );
    assert!(server.get(&item.key()).is_none());
    assert!(state.saved.is_some());
    server.intercept(|_| Action::Pass);
    server.reset_log();
    client
        .upload_file(&item, file.path(), MULTI, &mut state)
        .unwrap();
    assert!(!server.requests().iter().any(|r| r.method == "PUT"));
    assert_eq!(server.get(&item.key()).unwrap(), b"first");
}

#[test]
fn content_port_bounds_non_seekable_streams_and_validates_eof_before_publication() {
    use echo_core::application::ports::object_store::{ContentStore, Start};
    use std::io::Read;
    let (server, client) = client();
    for len in [6, 8 * 1024 * 1024 + 1] {
        let bytes = vec![47; len];
        let (_, resource) = original(&bytes);
        for mut invalid in [&bytes[..len - 1], &[0; 6][..]] {
            assert_eq!(
                client.create(&resource, &mut invalid),
                Err(StoreError::Invalid)
            );
            assert!(server.get(&resource.key()).is_none());
            assert_eq!(server.active_uploads(), 0);
        }
        let mut extra = bytes.as_slice().chain(&b"trailing"[..]);
        assert_eq!(
            client.create(&resource, &mut extra),
            Err(StoreError::Invalid)
        );
        assert!(server.get(&resource.key()).is_none());
        assert_eq!(server.active_uploads(), 0);
        let tag = client.create(&resource, &mut bytes.as_slice()).unwrap();
        let mut stream = client.open(&resource, Start::Beginning).unwrap();
        assert_eq!(stream.token, tag);
        let mut actual = Vec::new();
        stream.reader.read_to_end(&mut actual).unwrap();
        assert_eq!(actual, bytes);
        assert_eq!(
            client.create(&resource, &mut bytes.as_slice()),
            Err(StoreError::Changed)
        );
        assert_eq!(server.active_uploads(), 0);
    }
}

#[test]
fn catalog_hits_do_not_read_local_bytes() {
    let (server, client) = client();
    let (file, item) = original(b"music");
    let mut state = Control {
        indexed: Some(item.clone()),
        ..Control::default()
    };
    let accounting = client.read_accounting();
    accounting.reset();
    assert_eq!(
        client.upload_file(
            &item,
            &file.path().with_extension("missing"),
            UploadPolicy::default(),
            &mut state
        ),
        Ok(UploadOutcome::Indexed)
    );
    assert!(server.requests().is_empty());
    for stage in ReadStage::ALL {
        assert_eq!(
            accounting.bytes(stage),
            0,
            "trusted catalog hit read bytes in {}",
            stage.as_str()
        );
    }
}

#[test]
fn upload_accounting_separates_send_retry_resume_and_source_change_without_pre_read() {
    // Single PUT reads and validates the exact bytes it sends once.
    let (server, client) = client();
    let (file, item) = original(b"music");
    let policy = UploadPolicy {
        single_put_limit: item.byte_len,
        ..MULTI
    };
    let accounting = client.read_accounting();
    accounting.reset();
    client
        .upload_file(&item, file.path(), policy, &mut Control::default())
        .unwrap();
    assert_eq!(server.get(&item.key()).unwrap(), b"music");
    assert_eq!(accounting.bytes(ReadStage::UploadSend), 5);
    assert_eq!(accounting.bytes(ReadStage::UploadRetry), 0);
    assert_eq!(accounting.bytes(ReadStage::UploadResumePrefix), 0);
    assert_eq!(accounting.bytes(ReadStage::UploadSourceChanged), 0);
    assert_eq!(accounting.bytes(ReadStage::UploadRemoteVerify), 0);
    assert_eq!(accounting.local_total(), 5);

    // Fresh multipart also reads each part once, with no whole-file pre-read.
    let (server, client) = fresh_client();
    let bytes = vec![72; PART + 11];
    let (file, item) = original(&bytes);
    let accounting = client.read_accounting();
    accounting.reset();
    client
        .upload_file(&item, file.path(), MULTI, &mut Control::default())
        .unwrap();
    assert_eq!(server.get(&item.key()).unwrap(), bytes);
    assert_eq!(accounting.bytes(ReadStage::UploadSend), bytes.len() as u64);
    assert_eq!(accounting.bytes(ReadStage::UploadRetry), 0);
    assert_eq!(accounting.bytes(ReadStage::UploadResumePrefix), 0);
    assert_eq!(accounting.bytes(ReadStage::UploadSourceChanged), 0);
    assert_eq!(accounting.local_total(), bytes.len() as u64);

    // A lost part reply is retried after re-reading the confirmed prefix.
    let (server, client) = fresh_client();
    let bytes = vec![72; PART + 11];
    let (file, item) = original(&bytes);
    let mut state = Control::default();
    server.intercept(|r| {
        if r.query.get("partNumber").is_some_and(|n| n == "2") {
            Action::LoseResponse
        } else {
            Action::Pass
        }
    });
    let accounting = client.read_accounting();
    accounting.reset();
    assert_eq!(
        client.upload_file(&item, file.path(), MULTI, &mut state),
        Err(StoreError::Unknown)
    );
    assert_eq!(accounting.local_total(), bytes.len() as u64);
    assert_eq!(accounting.bytes(ReadStage::UploadSend), bytes.len() as u64);
    assert_eq!(accounting.bytes(ReadStage::UploadRetry), 0);
    assert_eq!(accounting.bytes(ReadStage::UploadResumePrefix), 0);
    accounting.reset();
    server.intercept(|_| Action::Pass);
    client
        .upload_file(&item, file.path(), MULTI, &mut state)
        .unwrap();
    assert_eq!(server.get(&item.key()).unwrap(), bytes);
    assert_eq!(accounting.bytes(ReadStage::UploadResumePrefix), PART as u64);
    assert_eq!(accounting.bytes(ReadStage::UploadRetry), 11);
    assert_eq!(accounting.bytes(ReadStage::UploadSend), 0);
    assert_eq!(accounting.bytes(ReadStage::UploadSourceChanged), 0);
    assert_eq!(accounting.local_total(), bytes.len() as u64);

    // Source content that no longer matches the expected digest is charged to
    // source invalidation, never to a successful send.
    let (server, client) = fresh_client();
    let (file, item) = original(b"first");
    let accounting = client.read_accounting();
    accounting.reset();
    fs::write(file.path(), b"other").unwrap();
    assert_eq!(
        client.upload_file(
            &item,
            file.path(),
            UploadPolicy::default(),
            &mut Control::default()
        ),
        Err(StoreError::Changed)
    );
    assert!(server.requests().iter().all(|r| r.method == "GET"));
    assert_eq!(accounting.bytes(ReadStage::UploadSourceChanged), 5);
    assert_eq!(accounting.bytes(ReadStage::UploadSend), 0);
    assert_eq!(accounting.local_total(), 5);
}

#[test]
fn source_replacement_during_send_is_charged_to_source_invalidation() {
    for policy in [UploadPolicy::default(), MULTI] {
        let (server, client) = client();
        let (file, item) = original(b"first");
        let path = file.path().to_owned();
        server.reset_log();
        server.intercept(move |r| {
            if (policy.single_put_limit != 0 && r.method == "GET")
                || (policy.single_put_limit == 0 && r.method == "PUT")
            {
                let replacement = NamedTempFile::new_in(path.parent().unwrap()).unwrap();
                fs::write(replacement.path(), b"first").unwrap();
                replacement.persist(&path).unwrap();
            }
            Action::Pass
        });
        let accounting = client.read_accounting();
        accounting.reset();
        assert_eq!(
            client.upload_file(&item, file.path(), policy, &mut Control::default()),
            Err(StoreError::Changed)
        );
        assert!(server.get(&item.key()).is_none());
        assert_eq!(accounting.bytes(ReadStage::UploadSourceChanged), 5);
        assert_eq!(accounting.bytes(ReadStage::UploadSend), 0);
        assert_eq!(accounting.local_total(), 5);
    }
}
