//! A one-request HTTPS peer for exact response and framing tests.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use echo_object_store::{Addressing, Credentials, Endpoint};
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const ACCESS: &str = "local-test-writer";
pub const SECRET: &str = "local-test-secret";

pub fn credentials() -> Credentials {
    Credentials::new(ACCESS, SECRET).unwrap()
}

pub fn endpoint(origin: &str) -> Endpoint {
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
pub struct Request {
    pub line: String,
    pub fields: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

pub fn peer(reply: impl Into<String>) -> (Endpoint, String, JoinHandle<Request>) {
    let reply = reply.into();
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
