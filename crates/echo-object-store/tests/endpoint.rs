//! Exercise the actual HTTPS stack against a local ephemeral S3 peer.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use echo_core::application::ports::object_store::{StoreError, VersionStore};
use echo_core::domain::object_store::PageRef;
use echo_object_store::{Addressing, Credentials, Endpoint, S3Client};
use hmac::{Hmac, KeyInit, Mac};
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use uuid::Uuid;

const ACCESS: &str = "local-test-writer";
const SECRET: &str = "local-test-secret";

fn credentials() -> Credentials {
    Credentials::new(ACCESS, SECRET).unwrap()
}

fn endpoint(origin: &str) -> Endpoint {
    Endpoint::new(
        origin,
        "us-east-1",
        "test-bucket",
        "专用/with space",
        Addressing::Path,
    )
    .unwrap()
}

#[derive(Default)]
struct Request {
    line: String,
    fields: BTreeMap<String, String>,
    body: Vec<u8>,
}

fn peer(reply: &'static str) -> (Endpoint, String, JoinHandle<Request>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let target = endpoint(&format!("https://{}", listener.local_addr().unwrap()));
    let key = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
    let pem = format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        STANDARD.encode(key.cert.der())
    );
    let config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![key.cert.der().clone()],
                PrivatePkcs8KeyDer::from(key.key_pair.serialize_der()).into(),
            )
            .unwrap();
    let worker = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let connection = ServerConnection::new(Arc::new(config)).unwrap();
        let mut input = BufReader::new(StreamOwned::new(connection, socket));
        let mut req = Request::default();
        if input.read_line(&mut req.line).is_err() {
            return req;
        }
        loop {
            let mut line = String::new();
            assert_ne!(input.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            req.fields
                .insert(name.to_lowercase(), value.trim().to_owned());
        }
        let len = req
            .fields
            .get("content-length")
            .map_or(0, |s| s.parse().unwrap());
        req.body.resize(len, 0);
        input.read_exact(&mut req.body).unwrap();
        input.get_mut().write_all(reply.as_bytes()).unwrap();
        input.get_mut().flush().unwrap();
        req
    });
    (target, pem, worker)
}

#[test]
fn tls_request_signs_the_exact_host_prefix_condition_and_bytes() {
    let (target, pem, peer) = peer("HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\n\r\n");
    let store = S3Client::with_ca_pem(target, credentials(), pem.as_bytes()).unwrap();
    assert_eq!(store.head(Some("\"current\"")).unwrap(), None);
    let request = peer.join().unwrap();
    let path = "/test-bucket/%E4%B8%93%E7%94%A8/with%20space/head.json";
    assert_eq!(request.line, format!("GET {path} HTTP/1.1\r\n"));
    assert!(request.body.is_empty());
    let fields = request.fields;
    let host = &fields["host"];
    let stamp = &fields["x-amz-date"];
    let date = &stamp[..8];
    let hash = hex::encode(Sha256::digest(request.body));
    assert_eq!(fields["if-none-match"], "\"current\"");
    assert_eq!(fields["x-amz-content-sha256"], hash);
    let names = "host;if-none-match;x-amz-content-sha256;x-amz-date";
    let canonical = format!("GET\n{path}\n\nhost:{host}\nif-none-match:\"current\"\nx-amz-content-sha256:{hash}\nx-amz-date:{stamp}\n\n{names}\n{hash}");
    let scope = format!("{date}/us-east-1/s3/aws4_request");
    let input = format!(
        "AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}",
        hex::encode(Sha256::digest(canonical))
    );
    let mut key = format!("AWS4{SECRET}").into_bytes();
    for part in [date, "us-east-1", "s3", "aws4_request", &input] {
        let mut hmac = Hmac::<Sha256>::new_from_slice(&key).unwrap();
        hmac.update(part.as_bytes());
        key = hmac.finalize().into_bytes().to_vec();
    }
    assert_eq!(
        fields["authorization"],
        format!(
            "AWS4-HMAC-SHA256 Credential={ACCESS}/{scope}, SignedHeaders={names}, Signature={}",
            hex::encode(key)
        )
    );
}

#[test]
fn untrusted_tls_receives_no_request() {
    let (target, _, peer) = peer("");
    let store = S3Client::new(target, credentials()).unwrap();
    assert_eq!(store.head(None), Err(StoreError::Unavailable));
    assert!(peer.join().unwrap().line.is_empty());
}

#[test]
fn refuses_redirects_and_does_not_echo_error_body_or_credentials() {
    for (response,expected) in [
        ("HTTP/1.1 307 Temporary Redirect\r\nLocation: https://127.0.0.1:1/stolen\r\nContent-Length: 0\r\n\r\n",StoreError::Incompatible),
        ("HTTP/1.1 403 Forbidden\r\nContent-Length: 17\r\n\r\nlocal-test-secret", StoreError::Denied),
    ] {
        let (target, pem, peer) = peer(response);
        let store = S3Client::with_ca_pem(target.clone(),credentials(),pem.as_bytes()).unwrap();
        let error = store.head(None).unwrap_err();
        assert_eq!(error, expected);
        let log = format!("{:?} {target:?} {store:?} {error} {error:?}",credentials());
        for private in [SECRET, ACCESS, "127.0.0.1", "专用", "test-bucket", "Signature="] {
            assert!(!log.contains(private));
        }
        peer.join().unwrap();
    }
}

#[test]
fn accepts_virtual_host_or_path_but_rejects_ambiguous_targets() {
    let valid = "https://s3.example.com:9443";
    let validate = |origin, bucket, prefix| {
        Endpoint::new(origin, "us-east-1", bucket, prefix, Addressing::VirtualHost)
    };
    validate(valid, "echo-test", "users/one").unwrap();
    for origin in [
        "http://s3.example.com",
        "https://test@host",
        "https://host/%2e%2e/",
        "https://host?test",
        "https://host#fragment",
        "https://h\\ost",
        "https://127.0.0.1",
        "https://host:0",
        "https://user:pass@host",
    ] {
        assert!(validate(origin, "echo-test", "test").is_err());
    }
    for bucket in ["a", "bucket/path", "a..b", "Aaa", "127.0.0.1", "-root"] {
        assert!(validate(valid, bucket, "test").is_err());
    }
    for prefix in [
        "",
        "/",
        "../escape",
        "foo//bar",
        "folder/%2e%2e",
        "a\\b",
        "a#b",
        "a?b",
        "a:b",
        "a/./test",
        "data/",
    ] {
        assert!(validate(valid, "echo-test", prefix).is_err());
    }
}

#[test]
fn ordinary_access_is_scoped_and_unsafe_preconditions_fail_before_network() {
    assert!(!credentials().permits_cleanup());
    assert!(Credentials::for_cleanup(ACCESS, SECRET)
        .unwrap()
        .permits_cleanup());
    assert!(Credentials::new("bad/region", SECRET).is_err());
    assert!(Credentials::new(ACCESS, "").is_err());
    let store = S3Client::new(endpoint("https://127.0.0.1:1"), credentials()).unwrap();
    let mut page = PageRef::new(Uuid::new_v4(), Uuid::new_v4(), b"valid");
    assert_eq!(store.create_page(&page, b"other"), Err(StoreError::Invalid));
    page.key = "../other-prefix/file".to_owned();
    assert!(matches!(store.page(&page), Err(StoreError::Protocol(_))));
    assert_eq!(store.head(Some("*")), Err(StoreError::Invalid));
    assert_eq!(
        store.head(Some("\"one\",\"two\"")),
        Err(StoreError::Invalid)
    );
}
