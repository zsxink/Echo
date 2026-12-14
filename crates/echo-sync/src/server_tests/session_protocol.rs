//! Session version rejection must precede library access, even with valid tokens.

use super::*;

#[tokio::test]
async fn retained_credentials_cannot_bypass_the_session_version_gate() {
    let fixture = Fixture::new();
    for version in [None, Some("2"), Some("4"), Some("03"), Some("3, 2")] {
        for (method, uri, body) in [
            ("POST", "/v1/mutations/batch", "[{}]"),
            ("GET", "/v1/commits", ""),
            ("POST", "/v1/snapshots", ""),
            ("POST", "/v1/resources/prepare", "{}"),
            ("PUT", "/v1/resources/upload/chunk-batches", ""),
        ] {
            let mut request = Request::builder()
                .method(method)
                .uri(uri)
                .header("authorization", format!("Bearer {TOKEN}"))
                .header("content-type", "application/json");
            if let Some(version) = version {
                request = request.header(crate::protocol::SESSION_PROTOCOL_HEADER, version);
            }
            let response = TowerToHyperService::new(host_router(fixture.state.clone()))
                .call(request.body(Body::from(body)).unwrap())
                .await
                .unwrap();
            assert_error(
                response,
                StatusCode::BAD_REQUEST,
                "unsupported_session_protocol",
            )
            .await;
        }
    }
    assert_eq!(fixture.ledger.reads.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.ledger.published.load(Ordering::SeqCst), 0);
    assert!(fixture.ledger.staged.lock().unwrap().is_none());
}

#[tokio::test]
async fn current_session_accepts_version_two_commit_evidence() {
    let fixture = Fixture::new();
    assert_eq!(PROTOCOL_VERSION, 3);
    assert_eq!(fixture.mutation.protocol_version, 2);
    let response = fixture
        .request(
            "POST",
            "/v1/mutations/batch",
            Some(TOKEN),
            serde_json::to_string(&vec![fixture.mutation.clone()]).unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(fixture.ledger.published.load(Ordering::SeqCst), 1);
}
