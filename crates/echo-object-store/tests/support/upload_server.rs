//! Stateful loopback S3 peer. Faults run after reading the signed body,
//! before evaluating its conditions. Losing a reply still commits the write.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use echo_object_store::{Addressing, Credentials, Endpoint, S3Client};
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub key: String,
    pub query: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub len: usize,
}

pub enum Action {
    Pass,
    Status(u16),
    LoseResponse,
    Race(Vec<u8>),
    Reply(u16, String),
    /// Replace another key's bytes (new `ETag`) before evaluating this request's
    /// conditions, e.g. to simulate a concurrent claim version change.
    #[allow(dead_code)]
    ReplaceKey(String, Vec<u8>),
}

pub struct Server {
    addr: SocketAddr,
    ca: String,
    state: Arc<Mutex<State>>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub fn new() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let key = rcgen::generate_simple_self_signed(vec![addr.ip().to_string()]).unwrap();
        let ca = format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            STANDARD.encode(key.cert.der())
        );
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
        let state = Arc::new(Mutex::new(State::default()));
        let server = state.clone();
        let thread = thread::spawn(move || {
            for stream in listener.incoming() {
                let socket = stream.unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                if socket.peek(&mut [0]).unwrap() == 0 {
                    break;
                }
                serve(socket, config.clone(), &server);
            }
        });
        Self {
            addr,
            ca,
            state,
            thread: Some(thread),
        }
    }

    fn connect(&self, credentials: Credentials) -> S3Client {
        let endpoint = Endpoint::new(
            &format!("https://{}", self.addr),
            "us-east-1",
            "test-bucket",
            "scope",
            Addressing::Path,
        )
        .unwrap();
        S3Client::with_ca_pem(endpoint, credentials, self.ca.as_bytes()).unwrap()
    }

    pub fn client(&self) -> S3Client {
        self.connect(Credentials::new("writer", "test-secret").unwrap())
    }

    pub fn cleanup(&self) -> S3Client {
        self.connect(Credentials::for_cleanup("maintenance", "test-secret").unwrap())
    }

    pub fn seed(&self, key: &str, bytes: &[u8]) {
        self.state
            .lock()
            .unwrap()
            .objects
            .insert(key.into(), Blob::new(bytes.to_vec()));
    }

    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.state
            .lock()
            .unwrap()
            .objects
            .get(key)
            .map(|b| b.bytes.clone())
    }

    #[allow(dead_code)]
    pub fn keys(&self) -> Vec<String> {
        self.state.lock().unwrap().objects.keys().cloned().collect()
    }

    #[allow(dead_code)]
    pub fn etag(&self, key: &str) -> Option<String> {
        self.state
            .lock()
            .unwrap()
            .objects
            .get(key)
            .map(|b| b.tag.clone())
    }

    #[allow(dead_code)]
    pub fn allow_writer_claim_deletes(&self, allowed: bool) {
        self.state.lock().unwrap().writer_may_delete_claims = allowed;
    }

    pub fn requests(&self) -> Vec<Request> {
        self.state.lock().unwrap().requests.clone()
    }

    pub fn reset_log(&self) {
        self.state.lock().unwrap().requests.clear();
    }

    pub fn active_uploads(&self) -> usize {
        self.state.lock().unwrap().uploads.len()
    }

    pub fn intercept(&self, hook: impl FnMut(&Request) -> Action + Send + 'static) {
        self.state.lock().unwrap().hook = Some(Box::new(hook));
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(TcpStream::connect(self.addr));
        if let Some(worker) = self.thread.take() {
            let outcome = worker.join();
            if !thread::panicking() {
                outcome.unwrap();
            }
        }
    }
}

fn serve(socket: TcpStream, config: Arc<ServerConfig>, state: &Mutex<State>) {
    let mut stream = BufReader::new(StreamOwned::new(
        ServerConnection::new(config).unwrap(),
        socket,
    ));
    let mut line = String::new();
    stream.read_line(&mut line).unwrap();
    let mut words = line.split_whitespace();
    let method = words.next().unwrap().to_owned();
    let path = words.next().unwrap();
    let url = reqwest::Url::parse(&format!("https://localhost{path}")).unwrap();
    let key = if matches!(url.path(), "/test-bucket" | "/test-bucket/") {
        String::new()
    } else {
        let rest = url
            .path()
            .strip_prefix("/test-bucket/scope")
            .unwrap_or_else(|| panic!("unexpected request path {}", url.path()));
        rest.strip_prefix('/').unwrap_or(rest).to_owned()
    };
    let query = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let mut headers = BTreeMap::new();
    loop {
        let mut field = String::new();
        assert_ne!(stream.read_line(&mut field).unwrap(), 0);
        if field == "\r\n" {
            break;
        }
        let (k, v) = field.split_once(':').unwrap();
        headers.insert(k.to_ascii_lowercase(), v.trim().to_owned());
    }
    let len = headers
        .get("content-length")
        .map_or(0, |s| s.parse().unwrap());
    let mut body = vec![0; len];
    stream.read_exact(&mut body).unwrap();
    assert_eq!(
        headers["x-amz-content-sha256"],
        hex::encode(Sha256::digest(&body))
    );
    let request = Request {
        method,
        key,
        query,
        headers,
        len,
    };
    let head = request.method == "HEAD";
    let Some(reply) = state.lock().unwrap().handle(&request, body) else {
        return;
    };
    let out = stream.get_mut();
    write!(
        out,
        "HTTP/1.1 {} reply\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n",
        reply.status,
        reply.headers,
        reply.body.len()
    )
    .unwrap();
    if !head {
        out.write_all(&reply.body).unwrap();
    }
    out.flush().unwrap();
}

struct Reply {
    status: u16,
    headers: String,
    body: Vec<u8>,
}

impl Reply {
    const fn status(status: u16) -> Self {
        Self {
            status,
            headers: String::new(),
            body: vec![],
        }
    }

    fn xml(body: String) -> Self {
        Self {
            body: body.into_bytes(),
            ..Self::status(200)
        }
    }

    fn tagged(tag: &str) -> Self {
        Self {
            headers: format!("ETag: {tag}\r\n"),
            ..Self::status(200)
        }
    }
}

struct Blob {
    tag: String,
    bytes: Vec<u8>,
}

impl Blob {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            tag: format!("\"{}\"", Uuid::new_v4()),
            bytes,
        }
    }

    fn read(&self, req: &Request) -> Reply {
        let mut reply = Reply::tagged(&self.tag);
        if let Some(range) = req.headers.get("range") {
            let offset = range
                .strip_prefix("bytes=")
                .unwrap()
                .strip_suffix('-')
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let size = self.bytes.len();
            if offset >= size {
                return Reply::status(416);
            }
            reply.status = 206;
            write!(
                reply.headers,
                "Content-Range: bytes {offset}-{}/{size}\r\n",
                size - 1
            )
            .unwrap();
            reply.body = self.bytes[offset..].to_vec();
        } else {
            reply.body.clone_from(&self.bytes);
        }
        reply
    }
}

type Interceptor = Box<dyn FnMut(&Request) -> Action + Send>;
type Parts = BTreeMap<u16, Blob>;

#[derive(Default)]
struct State {
    objects: BTreeMap<String, Blob>,
    uploads: BTreeMap<(String, String), Parts>,
    requests: Vec<Request>,
    hook: Option<Interceptor>,
    writer_may_delete_claims: bool,
}

impl State {
    fn handle(&mut self, req: &Request, body: Vec<u8>) -> Option<Reply> {
        self.requests.push(req.clone());
        let action = self.hook.as_mut().map_or(Action::Pass, |f| f(req));
        let lose = matches!(action, Action::LoseResponse);
        match action {
            Action::Status(status) => return Some(Reply::status(status)),
            Action::Reply(status, xml) => {
                return Some(Reply {
                    status,
                    ..Reply::xml(xml)
                })
            }
            Action::Race(bytes) => {
                self.objects.insert(req.key.clone(), Blob::new(bytes));
            }
            Action::ReplaceKey(key, bytes) => {
                self.objects.insert(key, Blob::new(bytes));
            }
            Action::Pass | Action::LoseResponse => {}
        }
        let reply = self.dispatch(req, body);
        (!lose).then_some(reply)
    }

    fn dispatch(&mut self, req: &Request, body: Vec<u8>) -> Reply {
        let current = self.objects.get(&req.key);
        if req
            .headers
            .get("if-match")
            .is_some_and(|tag| current.map(|v| &v.tag) != Some(tag))
        {
            return Reply::status(412);
        }
        if current.is_some_and(|v| {
            req.headers
                .get("if-none-match")
                .is_some_and(|s| s == "*" || s == &v.tag)
        }) {
            return Reply::status(if req.method == "GET" { 304 } else { 412 });
        }
        if req.method == "GET" && req.query.get("list-type").is_some_and(|v| v == "2") {
            return self.list_objects(req);
        }
        if req.query.contains_key("uploads") && req.method == "POST" {
            let id = format!("id+/={}", Uuid::new_v4());
            self.uploads
                .insert((req.key.clone(), id.clone()), Parts::new());
            return Reply::xml(format!("<InitiateMultipartUploadResult><UploadId>{id}</UploadId></InitiateMultipartUploadResult>"));
        }
        if let Some(id) = req.query.get("uploadId") {
            return self.multipart(req, body, id);
        }
        match req.method.as_str() {
            "GET" | "HEAD" => current.map_or_else(|| Reply::status(404), |b| b.read(req)),
            "PUT" => {
                let blob = Blob::new(body);
                let reply = Reply::tagged(&blob.tag);
                self.objects.insert(req.key.clone(), blob);
                reply
            }
            "DELETE" if req.headers["authorization"].contains("Credential=writer/") => {
                if self.writer_may_delete_claims && req.key.starts_with("claims/") {
                    self.objects.remove(&req.key);
                    Reply::status(204)
                } else {
                    Reply::status(403)
                }
            }
            "DELETE" => {
                self.objects.remove(&req.key);
                Reply::status(204)
            }
            _ => Reply::status(400),
        }
    }

    fn list_objects(&self, req: &Request) -> Reply {
        let prefix = req.query.get("prefix").cloned().unwrap_or_default();
        let mut contents = String::new();
        let mut count = 0;
        for key in self.objects.keys() {
            if key.starts_with(&prefix) {
                write!(contents, "<Contents><Key>scope/{key}</Key></Contents>").unwrap();
                count += 1;
            }
        }
        Reply::xml(format!(
            "<ListBucketResult><Prefix>{prefix}</Prefix><KeyCount>{count}</KeyCount><IsTruncated>false</IsTruncated>{contents}</ListBucketResult>"
        ))
    }

    fn multipart(&mut self, req: &Request, body: Vec<u8>, id: &str) -> Reply {
        let target = (req.key.clone(), id.to_owned());
        let Some(parts) = self.uploads.get_mut(&target) else {
            return Reply::status(404);
        };
        match req.method.as_str() {
            "PUT" => {
                let number = req.query["partNumber"].parse().unwrap();
                let part = Blob::new(body);
                let reply = Reply::tagged(&part.tag);
                parts.insert(number, part);
                reply
            }
            "GET" => list_parts(req, id, parts),
            "DELETE" => {
                self.uploads.remove(&target);
                Reply::status(204)
            }
            "POST" => {
                let Some(blob) = assemble(parts, &body) else {
                    return Reply::status(400);
                };
                let result = Reply::xml(format!("<CompleteMultipartUploadResult><ETag>{}</ETag></CompleteMultipartUploadResult>", blob.tag));
                self.objects.insert(req.key.clone(), blob);
                self.uploads.remove(&target);
                result
            }
            _ => Reply::status(400),
        }
    }
}

fn list_parts(req: &Request, id: &str, parts: &Parts) -> Reply {
    let start: u16 = req
        .query
        .get("part-number-marker")
        .map_or(0, |s| s.parse().unwrap());
    let max: usize = req
        .query
        .get("max-parts")
        .map_or(1000, |s| s.parse().unwrap());
    let mut xml = format!("<ListPartsResult><Bucket>test-bucket</Bucket><Key>scope/{}</Key><UploadId>{id}</UploadId><PartNumberMarker>{start}</PartNumberMarker>", req.key);
    let mut rest = parts.range((start + 1)..);
    let mut last = start;
    for (&number, part) in rest.by_ref().take(max) {
        write!(
            xml,
            "<Part><PartNumber>{number}</PartNumber><ETag>{}</ETag><Size>{}</Size></Part>",
            part.tag,
            part.bytes.len()
        )
        .unwrap();
        last = number;
    }
    let more = rest.next().is_some();
    write!(xml, "<NextPartNumberMarker>{last}</NextPartNumberMarker><IsTruncated>{more}</IsTruncated></ListPartsResult>").unwrap();
    Reply::xml(xml)
}

#[derive(Deserialize)]
struct Complete {
    #[serde(rename = "Part")]
    parts: Vec<Part>,
}

#[derive(Deserialize)]
struct Part {
    #[serde(rename = "PartNumber")]
    number: u16,
    #[serde(rename = "ETag")]
    tag: String,
}

fn assemble(parts: &Parts, body: &[u8]) -> Option<Blob> {
    let completion: Complete = quick_xml::de::from_reader(body).ok()?;
    let mut bytes = vec![];
    for (i, part) in completion.parts.iter().enumerate() {
        let actual = parts.get(&part.number)?;
        if usize::from(part.number) != i + 1
            || actual.tag != part.tag
            || (i + 1 < completion.parts.len() && actual.bytes.len() < 5 * 1024 * 1024)
        {
            return None;
        }
        bytes.extend_from_slice(&actual.bytes);
    }
    Some(Blob::new(bytes))
}
