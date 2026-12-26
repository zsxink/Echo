//! A resume must prove the identity and exact extent of the suffix before
//! the receiver can append a single byte to the durable local prefix.
#[path = "support/tls_peer.rs"]
mod tls_peer;

use echo_core::application::ports::object_store::{
    ContentStore, ContentStream, Start, StoreError, StoreResult,
};
use echo_core::domain::object_store::{Digest, Resource, ResourceKind};
use echo_object_store::S3Client;
use std::io::Read;
use tls_peer::{credentials, endpoint, peer, Request};
use uuid::Uuid;

const TAG: &str = "\"first\"";
const RESUME: Start<'static> = Start::Resume {
    offset: 3,
    token: TAG,
};

fn sample() -> Resource {
    Resource {
        digest: Digest::of(b"abcdef"),
        byte_len: 6,
        resource_space_id: Uuid::from_u128(123),
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![Uuid::from_u128(456)],
    }
}

fn fetch(
    start: Start<'_>,
    status: u16,
    headers: &str,
    body: &str,
) -> (StoreResult<ContentStream>, Request) {
    let reply = format!("HTTP/1.1 {status} reply\r\nConnection: close\r\n{headers}\r\n\r\n{body}");
    let (target, ca, server) = peer(reply);
    let client = S3Client::with_ca_pem(target, credentials(), ca.as_bytes()).unwrap();
    let result = client.open(&sample(), start);
    (result, server.join().unwrap())
}

#[test]
fn full_and_resumed_get_stream_only_the_declared_bytes() {
    let (full, request) = fetch(
        Start::Beginning,
        200,
        "ETag: \"first\"\r\nContent-Length: 6",
        "abcdef",
    );
    assert!(request
        .line
        .ends_with(&format!("/{} HTTP/1.1\r\n", sample().key())));
    assert!(!request.fields.contains_key("range"));
    assert!(request.body.is_empty());
    let mut full = full.unwrap();
    assert_eq!(full.token, TAG);
    let mut bytes = [0; 3];
    full.reader.read_exact(&mut bytes).unwrap();
    drop(full);
    let (suffix, req) = fetch(
        RESUME,
        206,
        "ETag: \"first\"\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6",
        "def",
    );
    assert_eq!(req.fields["range"], "bytes=3-");
    assert_eq!(req.fields["if-match"], TAG);
    assert!(req.fields["authorization"].contains("host;if-match;range;"));
    let mut suffix = suffix.unwrap();
    assert_eq!(suffix.token, TAG);
    let mut combined = bytes.to_vec();
    assert_eq!(suffix.reader.read_to_end(&mut combined).unwrap(), 3);
    assert_eq!(Digest::of(&combined), sample().digest);
}

#[test]
fn invalid_suffix_cannot_be_mistaken_for_a_successful_resume() {
    for range in [
        "bytes 2-4/6",
        "bytes 3-4/6",
        "bytes 3-5/7",
        "bytes 3-5/*",
        "bytes 3-5/6\r\nContent-Range: bytes 0-2/6",
    ] {
        let headers = format!("ETag: {TAG}\r\nContent-Length: 3\r\nContent-Range: {range}");
        assert!(matches!(
            fetch(RESUME, 206, &headers, "def").0,
            Err(StoreError::Invalid)
        ));
    }
    for header in [
        "ETag: \"first\"\r\nContent-Length: 3",
        "ETag: \"first\"\r\nContent-Length: 4\r\nContent-Range: bytes 3-5/6",
        "ETag: \"first\"\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6\r\nContent-Encoding: gzip",
        "ETag: \"first\"\r\nETag: \"other\"\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6",
    ] {
        assert!(matches!(fetch(RESUME, 206, header, "def").0, Err(StoreError::Invalid)));
    }
}

#[test]
fn ignored_ranges_stale_versions_and_revoked_access_never_expose_a_reader() {
    for status in [200, 412, 416] {
        let result = fetch(
            RESUME,
            status,
            "ETag: \"first\"\r\nContent-Length: 6",
            "abcdef",
        )
        .0;
        assert!(matches!(result, Err(StoreError::Changed)));
    }
    let other = fetch(
        RESUME,
        206,
        "ETag: \"other\"\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6",
        "xyz",
    )
    .0;
    assert!(matches!(other, Err(StoreError::Changed)));
    for (status, expected) in [
        (403, StoreError::Denied),
        (404, StoreError::Missing),
        (502, StoreError::Unavailable),
    ] {
        assert_eq!(
            fetch(RESUME, status, "Content-Length: 0", "").0.err(),
            Some(expected)
        );
    }
}

#[test]
fn a_truncated_or_ambiguous_full_object_is_never_a_successful_read() {
    for headers in [
        "ETag: \"first\"\r\nContent-Length: 5",
        "ETag: \"first\"\r\nContent-Length: 6\r\nContent-Range: bytes 0-5/6",
        "ETag: W/\"first\"\r\nContent-Length: 6",
        "Content-Length: 6",
    ] {
        assert!(matches!(
            fetch(Start::Beginning, 200, headers, "abcde").0,
            Err(StoreError::Invalid)
        ));
    }
    let mut short = fetch(
        Start::Beginning,
        200,
        "ETag: \"first\"\r\nContent-Length: 6",
        "abc",
    )
    .0
    .unwrap();
    let error = short.reader.read_to_end(&mut Vec::new()).unwrap_err();
    assert!(!error.to_string().contains("127.0.0.1"));
}

#[test]
fn invalid_resource_or_resume_evidence_is_rejected_before_network() {
    let client = S3Client::new(endpoint("https://127.0.0.1:1"), credentials()).unwrap();
    for (offset, token) in [(6, TAG), (u64::MAX, TAG), (3, "*"), (3, "\"a\",\"b\"")] {
        assert!(matches!(
            client.open(&sample(), Start::Resume { offset, token }),
            Err(StoreError::Invalid)
        ));
    }
    let mut bad = sample();
    bad.mime = "image/jpeg".into();
    assert!(matches!(
        client.open(&bad, Start::Beginning),
        Err(StoreError::Protocol(_))
    ));
}
