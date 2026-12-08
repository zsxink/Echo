//! Batch transport keeps the resource authorization, ownership and byte budget.

use super::*;
use crate::resource_transfer::chunk_batch_wire::{self, CONTENT_TYPE, MAX_BODY_BYTES};
use crate::resource_transfer::{FileResourceStore, ResourceChunk};

async fn put(fixture: &Fixture, upload: &str, body: Vec<u8>, token: Option<&str>) -> Response {
    let mut request = Request::builder()
        .method("PUT")
        .uri(format!("/v1/resources/{upload}/chunk-batches"))
        .header(crate::protocol::SESSION_PROTOCOL_HEADER, PROTOCOL_VERSION)
        .header(
            "x-echo-binding",
            serde_json::to_string(&fixture.state.binding).unwrap(),
        )
        .header("content-type", CONTENT_TYPE);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    TowerToHyperService::new(host_router(fixture.state.clone()))
        .call(request.body(Body::from(body)).unwrap())
        .await
        .unwrap()
}

fn declaration(binding: SyncBinding, bytes: &[u8]) -> PrepareResource {
    PrepareResource {
        binding,
        resource: crate::protocol::ResourceRefDto {
            kind: echo_core::domain::sync::SharedResourceKind::Audio,
            content_hash: blake3::hash(bytes).to_hex().to_string(),
            length: bytes.len() as u64,
            media_type: "audio/flac".into(),
            relative_path: "media/batch.flac".into(),
        },
    }
}

fn encode(bytes: &[u8]) -> Vec<u8> {
    let chunks: Vec<_> = bytes
        .chunks(crate::protocol::MAX_RESOURCE_CHUNK_BYTES)
        .enumerate()
        .map(|(index, bytes)| ResourceChunk {
            index: u32::try_from(index).unwrap(),
            digest: *blake3::hash(bytes).as_bytes(),
            bytes,
        })
        .collect();
    chunk_batch_wire::encode(&chunks).unwrap()
}

#[tokio::test]
async fn resource_batch_preserves_owner_and_authorization_and_retries_once() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(FileResourceStore::new(directory.path().canonicalize().unwrap()).unwrap());
    let mut fixture = Fixture::new();
    fixture.state = fixture.state.with_resources(store.clone());
    let bytes = vec![9; crate::protocol::MAX_RESOURCE_CHUNK_BYTES + 3];
    let request = declaration(fixture.state.binding, &bytes);
    let progress = store.prepare(fixture.device, &request).unwrap();
    let body = encode(&bytes);
    assert_error(
        put(&fixture, &progress.upload_id, body.clone(), None).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    let foreign = store.prepare(DeviceId::new(), &request).unwrap();
    assert_error(
        put(&fixture, &foreign.upload_id, body.clone(), Some(TOKEN)).await,
        StatusCode::NOT_FOUND,
        "resource_not_found",
    )
    .await;
    assert!(store
        .prepare(fixture.device, &request)
        .unwrap()
        .confirmed_chunks
        .is_empty());
    for _ in 0..2 {
        let response = put(&fixture, &progress.upload_id, body.clone(), Some(TOKEN)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let encoded = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let ack: crate::resource_transfer::TransferProgress =
            serde_json::from_slice(&encoded).unwrap();
        assert_eq!(ack.upload_id, progress.upload_id);
        assert_eq!(ack.confirmed_chunks, [0, 1]);
    }
    fixture.authorization.0.store(false, Ordering::Release);
    assert_error(
        put(&fixture, &progress.upload_id, body, Some(TOKEN)).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    assert!(
        store
            .complete(request.binding, fixture.device, &progress.upload_id)
            .unwrap()
            .complete
    );
}

#[tokio::test]
async fn resource_batch_rejects_bad_bytes_and_bounds_before_advancing_the_upload() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(FileResourceStore::new(directory.path().canonicalize().unwrap()).unwrap());
    let mut fixture = Fixture::new();
    fixture.state = fixture.state.with_resources(store.clone());
    let bytes = vec![9; crate::protocol::MAX_RESOURCE_CHUNK_BYTES + 3];
    let request = declaration(fixture.state.binding, &bytes);
    let progress = store.prepare(fixture.device, &request).unwrap();
    let mut corrupt = encode(&bytes);
    *corrupt.last_mut().unwrap() ^= 1;
    for body in [corrupt, vec![5], vec![0]] {
        assert_error(
            put(&fixture, &progress.upload_id, body, Some(TOKEN)).await,
            StatusCode::BAD_REQUEST,
            "invalid_resource_transfer",
        )
        .await;
        assert!(store
            .prepare(fixture.device, &request)
            .unwrap()
            .confirmed_chunks
            .is_empty());
    }
    assert_eq!(
        put(
            &fixture,
            &progress.upload_id,
            vec![0; MAX_BODY_BYTES + 1],
            Some(TOKEN)
        )
        .await
        .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert!(store
        .prepare(fixture.device, &request)
        .unwrap()
        .confirmed_chunks
        .is_empty());
}

#[tokio::test]
async fn resource_batch_charges_each_chunk_to_the_existing_resource_budget() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(FileResourceStore::new(directory.path().canonicalize().unwrap()).unwrap());
    let mut fixture = Fixture::new();
    fixture.state = fixture.state.with_resources(store.clone());
    let bytes = vec![7; crate::protocol::MAX_RESOURCE_CHUNK_BYTES + 1];
    let request = declaration(fixture.state.binding, &bytes);
    let progress = store.prepare(fixture.device, &request).unwrap();
    for _ in 0..RESOURCE_REQUESTS_PER_WINDOW - 2 {
        assert!(allow_resource_request(&fixture.state, fixture.device));
    }
    let body = encode(&bytes);
    assert_eq!(
        put(&fixture, &progress.upload_id, body.clone(), Some(TOKEN))
            .await
            .status(),
        StatusCode::OK
    );
    assert_error(
        put(&fixture, &progress.upload_id, body, Some(TOKEN)).await,
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
    )
    .await;
    assert!(allow_request(&fixture.state, fixture.device));
}

#[cfg(feature = "client")]
#[path = "resource_batches_client.rs"]
mod client;
