//! Observations and fault injection for the pinned TLS merge fixture.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

#[derive(Default)]
pub(super) struct CommitRequests {
    pub gets: Mutex<Vec<axum::http::Uri>>,
    pub applied_reports: Mutex<Vec<echo_sync::protocol::CheckpointDto>>,
    pub fail_snapshot_continuation: AtomicBool,
    pub cap_ack_page: AtomicBool,
    pub cap_pull_page: AtomicBool,
}

impl CommitRequests {
    pub(super) async fn observe(
        &self,
        mut request: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        let path = request.uri().path();
        if path == "/v1/commits/applied" {
            let (parts, body) = request.into_parts();
            let bytes = axum::body::to_bytes(body, 1024).await.unwrap();
            self.applied_reports
                .lock()
                .unwrap()
                .push(serde_json::from_slice(&bytes).unwrap());
            request = axum::http::Request::from_parts(parts, axum::body::Body::from(bytes));
        } else if path == "/v1/snapshots" && self.fail_snapshot_continuation.load(Ordering::Relaxed)
        {
            if *request.method() == axum::http::Method::GET {
                return axum::response::IntoResponse::into_response(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                );
            }
            *request.uri_mut() = "/v1/snapshots?limit=1".parse().unwrap();
        } else if path == "/v1/commits" {
            assert_eq!(*request.method(), axum::http::Method::GET);
            self.gets.lock().unwrap().push(request.uri().clone());
            if self.cap_pull_page.load(Ordering::Relaxed) {
                let query = request
                    .uri()
                    .query()
                    .expect("the pull must request a limit");
                let (anchor, _) = query.rsplit_once("&limit=").unwrap();
                *request.uri_mut() = format!("{path}?{anchor}&limit=1").parse().unwrap();
            }
        } else if path == "/v1/mutations/batch" && self.cap_ack_page.load(Ordering::Relaxed) {
            let query = request
                .uri()
                .query()
                .expect("the push must request an ACK page");
            let (anchor, _) = query.rsplit_once("&limit=").unwrap();
            *request.uri_mut() = format!("{path}?{anchor}&limit=1").parse().unwrap();
        }
        next.run(request).await
    }
}
