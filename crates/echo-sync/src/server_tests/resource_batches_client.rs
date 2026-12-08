//! Real pinned TLS tests exercise batching and capability-only fallback.

use super::*;
use crate::client::tests::{decode_hex, CERTIFICATE, PRIVATE_KEY};
use crate::client::{ClientError, LanClient};
use crate::resource_transfer::{ResourceBatchSize, TransferProgress};
use axum::middleware::{from_fn, Next};
use axum::response::IntoResponse;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

#[derive(Clone, Copy)]
enum BatchReply {
    Native,
    Empty(StatusCode),
    Error(StatusCode, &'static str),
    InvalidAck,
    PartialAck,
}

#[derive(Default)]
struct Calls {
    prepare: AtomicUsize,
    batch: AtomicUsize,
    single: AtomicUsize,
}

struct TestServer {
    endpoint: reqwest::Url,
    calls: Arc<Calls>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start(state: HostApiState, reply: BatchReply) -> TestServer {
    let calls = Arc::new(Calls::default());
    let counter = Arc::clone(&calls);
    let router = host_router(state).layer(from_fn(
        move |request: axum::extract::Request, next: Next| {
            let counter = Arc::clone(&counter);
            async move {
                let path = request.uri().path();
                if path.ends_with("/prepare") {
                    counter.prepare.fetch_add(1, Ordering::Relaxed);
                } else if path.contains("/chunks/") {
                    counter.single.fetch_add(1, Ordering::Relaxed);
                } else if path.ends_with("/chunk-batches") {
                    counter.batch.fetch_add(1, Ordering::Relaxed);
                    match reply {
                        BatchReply::Native => (),
                        BatchReply::Empty(status) => return status.into_response(),
                        BatchReply::Error(status, code) => {
                            // Finish receiving the upload before simulating a
                            // business error, so the response is independent
                            // of whether the client is still writing the body.
                            axum::body::to_bytes(
                                request.into_body(),
                                crate::resource_transfer::chunk_batch_wire::MAX_BODY_BYTES,
                            )
                            .await
                            .unwrap();
                            return api_error(status, code);
                        }
                        BatchReply::InvalidAck => {
                            return Json(serde_json::json!({})).into_response()
                        }
                        BatchReply::PartialAck => {
                            let response = next.run(request).await;
                            let body = axum::body::to_bytes(response.into_body(), 4096)
                                .await
                                .unwrap();
                            let mut progress: TransferProgress =
                                serde_json::from_slice(&body).unwrap();
                            progress.confirmed_chunks.truncate(1);
                            return Json(progress).into_response();
                        }
                    }
                }
                next.run(request).await
            }
        },
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint =
        reqwest::Url::parse(&format!("https://{}/", listener.local_addr().unwrap())).unwrap();
    let tls = tls13_server_config(
        vec![CertificateDer::from(decode_hex(CERTIFICATE))],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(decode_hex(PRIVATE_KEY))),
    )
    .unwrap();
    let task = tokio::spawn(serve_tls(listener, tls, router));
    TestServer {
        endpoint,
        calls,
        task,
    }
}

struct Upload {
    _directory: tempfile::TempDir,
    store: Arc<FileResourceStore>,
    fixture: Fixture,
    request: PrepareResource,
    source: std::path::PathBuf,
}

fn upload_fixture() -> Upload {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(FileResourceStore::new(directory.path().canonicalize().unwrap()).unwrap());
    let mut fixture = Fixture::new();
    fixture.state = fixture.state.with_resources(store.clone());
    let bytes = vec![42; crate::protocol::MAX_RESOURCE_CHUNK_BYTES + 7];
    let request = declaration(fixture.state.binding, &bytes);
    let source = directory.path().join("source.flac");
    std::fs::write(&source, bytes).unwrap();
    Upload {
        _directory: directory,
        store,
        fixture,
        request,
        source,
    }
}

async fn upload(
    reply: BatchReply,
    size: ResourceBatchSize,
) -> (Result<TransferProgress, ClientError>, Arc<Calls>) {
    let upload = upload_fixture();
    let server = start(upload.fixture.state.clone(), reply).await;
    let client = LanClient::new(&decode_hex(CERTIFICATE), TOKEN.into())
        .unwrap()
        .with_resource_batch_size(size);
    let result = client
        .upload_resource_file(&server.endpoint, &upload.request, upload.source.clone())
        .await;
    if result.is_ok() {
        upload
            .store
            .verify_complete(upload.request.binding, &upload.request.resource)
            .unwrap();
    }
    (result, Arc::clone(&server.calls))
}

#[tokio::test]
async fn batch_upload_and_local_group_download_complete_one_resource() {
    let upload = upload_fixture();
    let server = start(upload.fixture.state.clone(), BatchReply::Native).await;
    let client = LanClient::new(&decode_hex(CERTIFICATE), TOKEN.into()).unwrap();
    let progress = client
        .upload_resource_file(&server.endpoint, &upload.request, upload.source.clone())
        .await
        .unwrap();
    assert!(progress.complete);
    assert_eq!(server.calls.batch.load(Ordering::Relaxed), 1);
    assert_eq!(server.calls.single.load(Ordering::Relaxed), 0);
    assert_eq!(server.calls.prepare.load(Ordering::Relaxed), 1);
    let destination = tempfile::tempdir().unwrap();
    let store =
        Arc::new(FileResourceStore::new(destination.path().canonicalize().unwrap()).unwrap());
    let owner = DeviceId::new();
    assert!(
        client
            .download_resource(&server.endpoint, owner, &upload.request, store.clone())
            .await
            .unwrap()
            .complete
    );
    store
        .verify_complete(upload.request.binding, &upload.request.resource)
        .unwrap();
    let reopened = FileResourceStore::new(destination.path().canonicalize().unwrap()).unwrap();
    assert!(reopened.prepare(owner, &upload.request).unwrap().complete);
    assert!(
        client
            .upload_resource_file(&server.endpoint, &upload.request, upload.source)
            .await
            .unwrap()
            .complete
    );
    assert_eq!(
        server.calls.batch.load(Ordering::Relaxed),
        1,
        "a completed retry transfers no new bytes"
    );
}

#[tokio::test]
async fn only_missing_batch_capability_falls_back_without_redeclaring_the_upload() {
    for reply in [
        BatchReply::Empty(StatusCode::NOT_FOUND),
        BatchReply::Empty(StatusCode::METHOD_NOT_ALLOWED),
        BatchReply::Error(
            StatusCode::NOT_IMPLEMENTED,
            "resource_chunk_batches_unsupported",
        ),
    ] {
        let (result, calls) = upload(reply, ResourceBatchSize::default()).await;
        assert!(result.unwrap().complete);
        assert_eq!(calls.batch.load(Ordering::Relaxed), 1);
        assert_eq!(calls.single.load(Ordering::Relaxed), 2);
        assert_eq!(calls.prepare.load(Ordering::Relaxed), 1);
    }
}

#[tokio::test]
async fn batch_business_errors_and_incomplete_ack_never_trigger_single_chunk_fallback() {
    for (status, code) in [
        (StatusCode::NOT_FOUND, "resource_not_found"),
        (StatusCode::UNAUTHORIZED, "unauthorized"),
        (StatusCode::CONFLICT, "library_binding_mismatch"),
        (StatusCode::BAD_REQUEST, "invalid_resource_transfer"),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "resource_storage_unavailable",
        ),
    ] {
        let (result, calls) = upload(
            BatchReply::Error(status, code),
            ResourceBatchSize::default(),
        )
        .await;
        assert!(
            matches!(&result, Err(ClientError::HostRejectedCode(actual, reason)) if *actual == status && reason == code),
            "expected {status} {code}, got {result:?}"
        );
        assert_eq!(calls.single.load(Ordering::Relaxed), 0);
        assert_eq!(calls.prepare.load(Ordering::Relaxed), 1);
    }
    for reply in [BatchReply::InvalidAck, BatchReply::PartialAck] {
        let (result, calls) = upload(reply, ResourceBatchSize::default()).await;
        assert!(matches!(result, Err(ClientError::InvalidResponseBody)));
        assert_eq!(calls.single.load(Ordering::Relaxed), 0);
    }
}

#[tokio::test]
async fn configured_single_chunk_mode_keeps_the_original_upload_path() {
    let (result, calls) = upload(BatchReply::Native, ResourceBatchSize::SINGLE).await;
    assert!(result.unwrap().complete);
    assert_eq!(calls.batch.load(Ordering::Relaxed), 0);
    assert_eq!(calls.single.load(Ordering::Relaxed), 2);
}
