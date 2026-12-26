//! Minimal TLS-terminating fault proxy in front of the real isolated `RustFS`
//! endpoint. It forwards the exact signed request (including Host) so the
//! server still performs every conditional write and multipart completion,
//! while allowing a real response drop and request/body accounting.
use super::harness::rustfs::TestEnvironment;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use echo_object_store::S3Client;
use reqwest::blocking::Client;
use reqwest::Method;
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const MAX_PROXY_BODY: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
enum Fault {
    DropResponseOnPart(u16),
    DropResponseOnSinglePut,
}

#[derive(Clone, Debug)]
pub struct LogEntry {
    pub method: String,
    pub part_number: Option<u16>,
    pub body_len: usize,
    pub faulted: bool,
    pub status: Option<u16>,
}

#[derive(Default)]
struct ProxyState {
    log: Vec<LogEntry>,
    fault: Option<Fault>,
}

pub struct FaultProxy {
    addr: SocketAddr,
    ca_pem: String,
    state: Arc<Mutex<ProxyState>>,
    thread: Option<JoinHandle<()>>,
}

impl FaultProxy {
    pub fn start(env: &TestEnvironment) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fault proxy");
        let addr = listener.local_addr().expect("proxy address");
        let key = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()])
            .expect("generate proxy certificate");
        let ca_pem = format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            STANDARD.encode(key.cert.der())
        );
        let config = Arc::new(
            ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .expect("proxy TLS versions")
                .with_no_client_auth()
                .with_single_cert(
                    vec![key.cert.der().clone()],
                    PrivatePkcs8KeyDer::from(key.key_pair.serialize_der()).into(),
                )
                .expect("proxy TLS certificate"),
        );
        let upstream = upstream_client(env);
        let origin = env.origin().trim_end_matches('/').to_owned();
        let state = Arc::new(Mutex::new(ProxyState::default()));
        let worker_state = Arc::clone(&state);
        let thread = thread::spawn(move || {
            for connection in listener.incoming() {
                let Ok(socket) = connection else { continue };
                let _ = socket.set_read_timeout(Some(Duration::from_secs(120)));
                let _ = socket.set_write_timeout(Some(Duration::from_secs(120)));
                if socket.peek(&mut [0]).unwrap_or(1) == 0 {
                    break;
                }
                serve(socket, &config, &upstream, &origin, &worker_state);
            }
        });
        Self {
            addr,
            ca_pem,
            state,
            thread: Some(thread),
        }
    }

    pub fn client(&self, env: &TestEnvironment, prefix: &str, cleanup: bool) -> S3Client {
        env.build_client(
            &format!("https://{}", self.addr),
            prefix,
            Some(self.ca_pem.as_bytes()),
            cleanup,
        )
    }

    pub fn inject_drop_response_on_part(&self, part: u16) {
        self.state.lock().expect("proxy state").fault = Some(Fault::DropResponseOnPart(part));
    }

    pub fn inject_drop_response_on_single_put(&self) {
        self.state.lock().expect("proxy state").fault = Some(Fault::DropResponseOnSinglePut);
    }

    pub fn reset_log(&self) {
        self.state.lock().expect("proxy state").log.clear();
    }

    pub fn requests(&self) -> Vec<LogEntry> {
        self.state.lock().expect("proxy state").log.clone()
    }
}

impl Drop for FaultProxy {
    fn drop(&mut self) {
        let _ = TcpStream::connect(self.addr);
        if let Some(worker) = self.thread.take() {
            let outcome = worker.join();
            if !thread::panicking() {
                outcome.expect("fault proxy thread");
            }
        }
    }
}

fn upstream_client(env: &TestEnvironment) -> Client {
    let mut builder = Client::builder()
        .use_rustls_tls()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(90));
    if let Some(pem) = env.ca_pem() {
        let certificate = reqwest::Certificate::from_pem(pem).expect("load upstream test CA");
        builder = builder.add_root_certificate(certificate);
    }
    builder.build().expect("build upstream proxy client")
}

#[allow(clippy::too_many_lines)]
fn serve(
    socket: TcpStream,
    config: &Arc<ServerConfig>,
    upstream: &Client,
    origin: &str,
    state: &Mutex<ProxyState>,
) {
    let connection = ServerConnection::new(Arc::clone(config)).expect("proxy TLS connection");
    let mut stream = BufReader::new(StreamOwned::new(connection, socket));
    let mut request_line = String::new();
    if stream.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut words = request_line.split_whitespace();
    let method = words.next().unwrap_or("").to_owned();
    let target = words.next().unwrap_or("").to_owned();
    let mut headers = Vec::new();
    let mut host = None;
    loop {
        let mut field = String::new();
        if stream.read_line(&mut field).unwrap_or(0) == 0 || field == "\r\n" {
            break;
        }
        let Some((name, value)) = field.split_once(':') else {
            return;
        };
        let value = value.trim().to_owned();
        if name.eq_ignore_ascii_case("host") {
            host = Some(value.clone());
        }
        headers.push((name.to_owned(), value));
    }
    let length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0_u8; length];
    if stream.read_exact(&mut body).is_err() {
        return;
    }
    let query = target.split_once('?').map_or("", |(_, query)| query);
    let part_number = query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (key == "partNumber")
            .then(|| value.parse::<u16>().ok())
            .flatten()
    });
    let drop_response = {
        let mut state = state.lock().expect("proxy state");
        let matched = match state.fault {
            Some(Fault::DropResponseOnPart(part))
                if method == "PUT" && part_number == Some(part) =>
            {
                true
            }
            Some(Fault::DropResponseOnSinglePut)
                if method == "PUT" && part_number.is_none() && !query.contains("uploadId") =>
            {
                true
            }
            _ => false,
        };
        if matched {
            state.fault = None;
        }
        matched
    };
    let url = format!("{origin}{target}");
    let request_method = Method::from_bytes(method.as_bytes()).unwrap_or(Method::GET);
    let mut request = upstream.request(request_method, &url);
    for (name, value) in &headers {
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host"
                | "content-length"
                | "connection"
                | "keep-alive"
                | "transfer-encoding"
                | "proxy-connection"
                | "upgrade"
        ) {
            continue;
        }
        request = request.header(name.as_str(), value.as_str());
    }
    if let Some(host) = host {
        request = request.header("host", host);
    }
    let response = request.body(body).send();
    let Ok(response) = response else {
        state.lock().expect("proxy state").log.push(LogEntry {
            method,
            part_number,
            body_len: length,
            faulted: drop_response,
            status: None,
        });
        return;
    };
    let status = response.status();
    let upstream_headers = response.headers().clone();
    let mut response_body = Vec::new();
    if method != "HEAD" {
        let mut limited = response.take(MAX_PROXY_BODY + 1);
        if limited.read_to_end(&mut response_body).is_err()
            || u64::try_from(response_body.len()).unwrap_or(u64::MAX) > MAX_PROXY_BODY
        {
            return;
        }
    }
    state.lock().expect("proxy state").log.push(LogEntry {
        method: method.clone(),
        part_number,
        body_len: length,
        faulted: drop_response,
        status: Some(status.as_u16()),
    });
    if drop_response {
        // Upstream already committed the write; dropping the TLS stream
        // without a response is the wire-level lost reply.
        return;
    }
    let out = stream.get_mut();
    let reason = status.canonical_reason().unwrap_or("");
    let _ = write!(out, "HTTP/1.1 {} {reason}\r\n", status.as_u16());
    for (name, value) in &upstream_headers {
        let lower = name.as_str().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "transfer-encoding" | "connection" | "keep-alive"
        ) {
            continue;
        }
        if lower == "content-length" {
            if method == "HEAD" {
                if let Ok(text) = value.to_str() {
                    let _ = write!(out, "content-length: {text}\r\n");
                }
            }
            continue;
        }
        if let Ok(text) = value.to_str() {
            let _ = write!(out, "{}: {text}\r\n", name.as_str());
        }
    }
    if method != "HEAD" && status.as_u16() != 204 && status.as_u16() != 304 {
        let _ = write!(out, "content-length: {}\r\n", response_body.len());
    }
    let _ = write!(out, "connection: close\r\n\r\n");
    if method != "HEAD" && status.as_u16() != 204 && status.as_u16() != 304 {
        let _ = out.write_all(&response_body);
    }
    let _ = out.flush();
}
