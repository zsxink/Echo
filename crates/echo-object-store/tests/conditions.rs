//! A loopback TLS proxy can strip conditions or replay stale reads.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use echo_core::application::ports::object_store::{Condition, StoreError, VersionStore};
use echo_core::domain::object_store::Head;
use echo_object_store::{Addressing, Credentials, Endpoint, S3Client};
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Proxy {
    Correct,
    StripCreate,
    StripMatch,
    Stale,
    BadGateway,
    Foreign,
}

#[derive(Default)]
struct Objects {
    data: HashMap<String, (String, Vec<u8>)>,
    writes: usize,
}

fn serve(socket: TcpStream, config: Arc<ServerConfig>, proxy: Proxy, state: &Mutex<Objects>) {
    let mut stream = BufReader::new(StreamOwned::new(
        ServerConnection::new(config).unwrap(),
        socket,
    ));
    let mut line = String::new();
    stream.read_line(&mut line).unwrap();
    let mut split = line.split_whitespace();
    let method = split.next().unwrap();
    let key = split.next().unwrap().strip_prefix("/test-bucket/").unwrap();
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        assert_ne!(stream.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        headers.insert(name.to_lowercase(), value.trim().to_string());
    }
    let mut bytes = vec![
        0;
        headers
            .get("content-length")
            .map_or(0, |v| v.parse().unwrap())
    ];
    stream.read_exact(&mut bytes).unwrap();
    let mut objects = state.lock().unwrap();
    let mut body = Vec::new();
    let mut token = String::new();
    let status = if key.starts_with('?') {
        let extra = if proxy == Proxy::Foreign {
            "<Contents><Key>scope/other</Key></Contents>"
        } else {
            ""
        };
        body=format!("<ListBucketResult><Prefix>scope/</Prefix><IsTruncated>false</IsTruncated><KeyCount>{}</KeyCount>{extra}</ListBucketResult>",usize::from(proxy==Proxy::Foreign)).into_bytes();
        200
    } else {
        assert!(key.starts_with("scope/probe/") || key == "scope/head.json");
        let current = objects.data.get(key);
        match method {
            "GET" if proxy == Proxy::BadGateway => 502,
            "GET" => {
                let (etag, value) = current.unwrap();
                token.clone_from(etag);
                body = if proxy == Proxy::Stale && objects.writes > 1 {
                    b"original".to_vec()
                } else {
                    value.clone()
                };
                200
            }
            "PUT"
                if (proxy != Proxy::StripCreate
                    && headers.contains_key("if-none-match")
                    && current.is_some())
                    || (proxy != Proxy::StripMatch
                        && headers
                            .get("if-match")
                            .is_some_and(|t| current.map(|v| &v.0) != Some(t))) =>
            {
                412
            }
            "PUT" => {
                objects.writes += 1;
                token = format!("\"{}\"", objects.writes);
                objects.data.insert(key.to_owned(), (token.clone(), bytes));
                200
            }
            "DELETE" => 403,
            _ => panic!("unexpected method"),
        }
    };
    drop(objects);
    let out = stream.get_mut();
    write!(out,"HTTP/1.1 {status} response\r\nETag: {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
    out.write_all(&body).unwrap();
    out.flush().unwrap();
}

fn with_proxy(proxy: Proxy, run: impl FnOnce(S3Client)) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let target = Endpoint::new(
        &format!("https://{addr}"),
        "us-east-1",
        "test-bucket",
        "scope",
        Addressing::Path,
    )
    .unwrap();
    let key = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
    let config = Arc::new(
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![key.cert.der().clone()],
                PrivatePkcs8KeyDer::from(key.key_pair.serialize_der()).into(),
            )
            .unwrap(),
    );
    let client = S3Client::with_ca_pem(
        target,
        Credentials::new("test", "test-secret").unwrap(),
        format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            STANDARD.encode(key.cert.der())
        )
        .as_bytes(),
    )
    .unwrap();
    let server = thread::spawn(move || {
        let state = Mutex::new(Objects::default());
        for connection in listener.incoming() {
            let socket = connection.unwrap();
            let mut byte = [0];
            if socket.peek(&mut byte).unwrap() == 0 {
                break;
            }
            serve(socket, config.clone(), proxy, &state);
        }
    });
    run(client);
    drop(TcpStream::connect(addr).unwrap());
    server.join().unwrap();
}

#[test]
fn broken_proxies_never_gain_publication_access() {
    for proxy in [
        Proxy::StripCreate,
        Proxy::StripMatch,
        Proxy::Stale,
        Proxy::BadGateway,
    ] {
        with_proxy(proxy, |mut client| {
            assert!(client.verify_conditions().is_err());
            let head = Head::initial(Uuid::new_v4(), Uuid::new_v4());
            assert_eq!(
                client.publish(Condition::Create, &head),
                Err(StoreError::Incompatible)
            );
        });
    }
}

#[test]
fn unknown_objects_block_initialization_even_after_successful_probe() {
    with_proxy(Proxy::Foreign, |mut client| {
        assert!(client.verify_conditions().unwrap().residual.is_some());
        let head = Head::initial(Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(
            client.publish(Condition::Create, &head),
            Err(StoreError::Incompatible)
        );
    });
}

#[test]
fn racing_initializers_observe_one_winner_and_stale_replacements_fail() {
    with_proxy(Proxy::Correct, |mut client| {
        client.verify_conditions().unwrap();
        let a = Head::initial(Uuid::new_v4(), Uuid::new_v4());
        let b = Head::initial(Uuid::new_v4(), Uuid::new_v4());
        let results = thread::scope(|scope| {
            let first = scope.spawn(|| client.publish(Condition::Create, &a));
            let second = client.publish(Condition::Create, &b);
            [first.join().unwrap(), second]
        });
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert!(results.contains(&Err(StoreError::Changed)));
        let winner = client.head(None).unwrap().unwrap();
        assert_eq!(winner.head, if results[0].is_ok() { a } else { b });
        let condition = Condition::Match(&winner.token);
        client
            .publish(condition, &winner.head.next().unwrap())
            .unwrap();
        assert_eq!(
            client.publish(condition, &winner.head.next().unwrap()),
            Err(StoreError::Changed)
        );
    });
}
