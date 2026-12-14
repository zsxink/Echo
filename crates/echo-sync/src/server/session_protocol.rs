//! Session compatibility gate, before any library route or body extraction.

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;

use crate::protocol::{PROTOCOL_VERSION, SESSION_PROTOCOL_HEADER};

pub(super) async fn require_current_session(request: Request, next: Next) -> Response<Body> {
    let path = request.uri().path();
    // Pairing checks its own version before creating handshake state. Health
    // remains available for discovery without granting access to library data.
    let separate_gate = matches!(
        path,
        "/v1/health" | "/v1/pairing/requests" | "/v1/pairing/confirmations"
    );
    let mut versions = request.headers().get_all(SESSION_PROTOCOL_HEADER).iter();
    let current = versions.next().is_some_and(|version| {
        version.to_str().ok() == Some(PROTOCOL_VERSION.to_string().as_str())
    }) && versions.next().is_none();
    if !separate_gate && !current {
        return super::api_error(StatusCode::BAD_REQUEST, "unsupported_session_protocol");
    }
    next.run(request).await
}
