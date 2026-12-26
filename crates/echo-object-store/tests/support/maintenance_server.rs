//! Stateful loopback S3 peer for maintenance tests. It serves scoped object,
//! multipart, versioning and paginated listings over verified HTTPS so tests
//! exercise the real signed adapter and its strict pagination checks.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use echo_core::domain::object_store::maintenance::VersioningState;
use echo_object_store::{Addressing, Credentials, Endpoint, S3Client};
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use time::OffsetDateTime;
use uuid::Uuid;

pub const BASE_EPOCH: u64 = 1_700_000_000;

#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub key: String,
    pub query: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
}

pub enum Action {
    Pass,
    Status(u16),
    LoseResponse,
    RaceKey(String, Vec<u8>),
    StartUpload(String, String),
    DeferDelete,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ListingFault {
    #[default]
    None,
    LastPageMalformed,
    LastPageWrongCount,
    DuplicateCursor,
    MissingNextToken,
    UnexpectedEndMarker,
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
        self.seed_at(key, bytes, BASE_EPOCH);
    }

    pub fn seed_at(&self, key: &str, bytes: &[u8], modified: u64) {
        self.state
            .lock()
            .unwrap()
            .objects
            .insert(key.into(), Blob::new_at(bytes.to_vec(), modified));
    }

    pub fn replace(&self, key: &str, bytes: &[u8]) {
        self.seed(key, bytes);
    }

    pub fn remove(&self, key: &str) -> Option<Vec<u8>> {
        self.state
            .lock()
            .unwrap()
            .objects
            .remove(key)
            .map(|blob| blob.bytes)
    }

    pub fn keys(&self) -> Vec<String> {
        self.state.lock().unwrap().objects.keys().cloned().collect()
    }

    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.state
            .lock()
            .unwrap()
            .objects
            .get(key)
            .map(|blob| blob.bytes.clone())
    }

    pub fn set_page_size(&self, size: usize) {
        self.state.lock().unwrap().page_size = size.clamp(1, 1000);
    }

    pub fn omit_listing_key(&self, key: Option<&str>) {
        self.state.lock().unwrap().omit_listing_key = key.map(str::to_owned);
    }

    pub fn set_listing_fault(&self, fault: ListingFault) {
        self.state.lock().unwrap().listing_fault = fault;
    }

    pub fn set_versioning(&self, state: VersioningState) {
        self.state.lock().unwrap().versioning = state;
    }

    pub fn seed_version(
        &self,
        key: &str,
        version_id: &str,
        byte_len: u64,
        is_latest: bool,
        delete_marker: bool,
        modified: u64,
    ) {
        self.state.lock().unwrap().versions.push(VersionEntry {
            key: key.into(),
            version_id: version_id.into(),
            byte_len,
            is_latest,
            delete_marker,
            modified,
        });
    }

    pub fn seed_upload(&self, key: &str, upload_id: &str, initiated: u64) {
        self.state
            .lock()
            .unwrap()
            .uploads
            .insert((key.into(), upload_id.into()), UploadInfo { initiated });
    }

    pub fn finish_upload(&self, key: &str, upload_id: &str, bytes: &[u8]) -> bool {
        let mut state = self.state.lock().unwrap();
        if state
            .uploads
            .remove(&(key.to_owned(), upload_id.to_owned()))
            .is_none()
        {
            return false;
        }
        state
            .objects
            .insert(key.into(), Blob::new_at(bytes.to_vec(), BASE_EPOCH));
        true
    }

    #[allow(clippy::significant_drop_tightening)]
    pub fn flush_deferred_deletes(&self) -> Vec<String> {
        let pending = {
            let mut state = self.state.lock().unwrap();
            std::mem::take(&mut state.pending_deletes)
        };
        let mut removed = Vec::new();
        {
            let mut state = self.state.lock().unwrap();
            for (key, token) in pending {
                let matches = state
                    .objects
                    .get(&key)
                    .is_some_and(|blob| blob.tag == token);
                if matches {
                    state.objects.remove(&key);
                    removed.push(key);
                }
            }
        }
        removed
    }

    pub fn requests(&self) -> Vec<Request> {
        self.state.lock().unwrap().requests.clone()
    }

    pub fn delete_requests(&self) -> Vec<Request> {
        self.requests()
            .into_iter()
            .filter(|request| request.method == "DELETE")
            .collect()
    }

    pub fn reset_log(&self) {
        self.state.lock().unwrap().requests.clear();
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
    let key = match url.path() {
        "/test-bucket/" | "/test-bucket" => String::new(),
        other => other
            .strip_prefix("/test-bucket/scope/")
            .unwrap()
            .to_owned(),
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
            status: 200,
            headers: "Content-Type: application/xml\r\n".into(),
            body: body.into_bytes(),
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
    modified: u64,
}

impl Blob {
    fn new_at(bytes: Vec<u8>, modified: u64) -> Self {
        Self {
            tag: format!("\"{}\"", Uuid::new_v4()),
            bytes,
            modified,
        }
    }

    fn read(&self) -> Reply {
        Reply {
            headers: format!(
                "ETag: {}\r\nLast-Modified: {}\r\n",
                self.tag,
                http_date(self.modified)
            ),
            body: self.bytes.clone(),
            ..Reply::status(200)
        }
    }
}

#[derive(Clone)]
struct UploadInfo {
    initiated: u64,
}

#[derive(Clone)]
struct VersionEntry {
    key: String,
    version_id: String,
    byte_len: u64,
    is_latest: bool,
    delete_marker: bool,
    modified: u64,
}

type Interceptor = Box<dyn FnMut(&Request) -> Action + Send>;

struct State {
    objects: BTreeMap<String, Blob>,
    uploads: BTreeMap<(String, String), UploadInfo>,
    versions: Vec<VersionEntry>,
    versioning: VersioningState,
    page_size: usize,
    omit_listing_key: Option<String>,
    listing_fault: ListingFault,
    pending_deletes: Vec<(String, String)>,
    requests: Vec<Request>,
    hook: Option<Interceptor>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            objects: BTreeMap::new(),
            uploads: BTreeMap::new(),
            versions: Vec::new(),
            versioning: VersioningState::Disabled,
            page_size: 1000,
            omit_listing_key: None,
            listing_fault: ListingFault::None,
            pending_deletes: Vec::new(),
            requests: Vec::new(),
            hook: None,
        }
    }
}

impl State {
    fn handle(&mut self, req: &Request, body: Vec<u8>) -> Option<Reply> {
        self.requests.push(req.clone());
        let action = self.hook.as_mut().map_or(Action::Pass, |f| f(req));
        let lose = matches!(action, Action::LoseResponse);
        match action {
            Action::Status(status) => return Some(Reply::status(status)),
            Action::RaceKey(key, bytes) => {
                self.objects.insert(key, Blob::new_at(bytes, BASE_EPOCH));
            }
            Action::StartUpload(key, upload_id) => {
                self.uploads.insert(
                    (key, upload_id),
                    UploadInfo {
                        initiated: BASE_EPOCH,
                    },
                );
            }
            Action::DeferDelete if req.method == "DELETE" => {
                let token = req.headers.get("if-match").cloned().unwrap_or_default();
                self.pending_deletes.push((req.key.clone(), token));
                return Some(Reply::status(204));
            }
            Action::Pass | Action::LoseResponse | Action::DeferDelete => {}
        }
        let reply = self.dispatch(req, body);
        (!lose).then_some(reply)
    }

    fn dispatch(&mut self, req: &Request, body: Vec<u8>) -> Reply {
        if req.key.is_empty() {
            return self.bucket(req);
        }
        if req.method == "DELETE"
            && req
                .headers
                .get("authorization")
                .is_some_and(|value| value.contains("Credential=writer/"))
        {
            return Reply::status(403);
        }
        let current = self.objects.get(&req.key);
        if let Some(tag) = req.headers.get("if-match") {
            if current.map(|blob| &blob.tag) != Some(tag) {
                return Reply::status(if current.is_none() && req.method == "DELETE" {
                    404
                } else {
                    412
                });
            }
        }
        if let Some(condition) = req.headers.get("if-none-match") {
            if current.is_some_and(|blob| condition == "*" || condition == &blob.tag) {
                return Reply::status(if req.method == "GET" || req.method == "HEAD" {
                    304
                } else {
                    412
                });
            }
        }
        match req.method.as_str() {
            "GET" | "HEAD" => current.map_or_else(|| Reply::status(404), Blob::read),
            "PUT" => {
                let blob = Blob::new_at(body, BASE_EPOCH);
                let reply = Reply::tagged(&blob.tag);
                self.objects.insert(req.key.clone(), blob);
                reply
            }
            "DELETE" => {
                if !req.headers.contains_key("if-match") {
                    return Reply::status(400);
                }
                if self.objects.remove(&req.key).is_some() {
                    Reply::status(204)
                } else {
                    Reply::status(404)
                }
            }
            _ => Reply::status(400),
        }
    }

    fn bucket(&self, req: &Request) -> Reply {
        match (req.method.as_str(), req.query.get("list-type")) {
            ("GET", Some(kind)) if kind == "2" => self.list_objects(req),
            ("GET", None) if req.query.contains_key("uploads") => self.list_uploads(req),
            ("GET", None) if req.query.contains_key("versions") => self.list_versions(req),
            ("GET", None) if req.query.contains_key("versioning") => versioning(self.versioning),
            _ => Reply::status(400),
        }
    }

    fn list_objects(&self, req: &Request) -> Reply {
        let prefix = req.query.get("prefix").cloned().unwrap_or_default();
        let mut keys: Vec<&String> = self
            .objects
            .keys()
            .filter(|key| {
                let full = format!("scope/{key}");
                full.starts_with(&prefix) && self.omit_listing_key.as_deref() != Some(key.as_str())
            })
            .collect();
        keys.sort_unstable();
        let offset = match req.query.get("continuation-token") {
            None => 0,
            Some(token) => match token
                .strip_prefix("cursor-")
                .and_then(|value| value.parse::<usize>().ok())
            {
                Some(offset) if offset <= keys.len() => offset,
                _ => return Reply::status(400),
            },
        };
        let end = (offset + self.page_size).min(keys.len());
        let page = &keys[offset..end];
        let truncated = end < keys.len();
        let mut xml = if !truncated && self.listing_fault == ListingFault::LastPageWrongCount {
            format!(
                "<ListObjectsV2Result><Prefix>{}</Prefix><KeyCount>{}</KeyCount><IsTruncated>false</IsTruncated>",
                xml_escape(&prefix),
                page.len() + 1
            )
        } else {
            format!(
                "<ListObjectsV2Result><Prefix>{}</Prefix><KeyCount>{}</KeyCount><IsTruncated>{}</IsTruncated>",
                xml_escape(&prefix),
                page.len(),
                truncated
            )
        };
        for key in page {
            let blob = &self.objects[*key];
            write!(
                xml,
                "<Contents><Key>scope/{}</Key><LastModified>{}</LastModified><ETag>{}</ETag><Size>{}</Size></Contents>",
                xml_escape(key),
                iso8601(blob.modified),
                xml_escape(&blob.tag),
                blob.bytes.len()
            )
            .unwrap();
        }
        if truncated {
            if self.listing_fault != ListingFault::MissingNextToken {
                let token = if self.listing_fault == ListingFault::DuplicateCursor {
                    format!("cursor-{}", self.page_size)
                } else {
                    format!("cursor-{end}")
                };
                write!(
                    xml,
                    "<NextContinuationToken>{token}</NextContinuationToken>"
                )
                .unwrap();
            }
        } else if self.listing_fault == ListingFault::UnexpectedEndMarker {
            xml.push_str("<NextContinuationToken>cursor-0</NextContinuationToken>");
        }
        if !truncated && self.listing_fault == ListingFault::LastPageMalformed {
            return Reply::xml("<ListObjectsV2Result><Prefix>scope/".into());
        }
        xml.push_str("</ListObjectsV2Result>");
        Reply::xml(xml)
    }

    fn list_uploads(&self, req: &Request) -> Reply {
        let prefix = req.query.get("prefix").cloned().unwrap_or_default();
        let mut xml = format!(
            "<ListMultipartUploadsResult><Prefix>{}</Prefix><IsTruncated>false</IsTruncated>",
            xml_escape(&prefix)
        );
        for ((key, upload_id), info) in &self.uploads {
            let full = format!("scope/{key}");
            if !full.starts_with(&prefix) {
                continue;
            }
            write!(
                xml,
                "<Upload><Key>scope/{}</Key><UploadId>{}</UploadId><Initiated>{}</Initiated></Upload>",
                xml_escape(key),
                xml_escape(upload_id),
                iso8601(info.initiated)
            )
            .unwrap();
        }
        xml.push_str("</ListMultipartUploadsResult>");
        Reply::xml(xml)
    }

    fn list_versions(&self, req: &Request) -> Reply {
        let prefix = req.query.get("prefix").cloned().unwrap_or_default();
        let mut entries: Vec<&VersionEntry> = self
            .versions
            .iter()
            .filter(|entry| format!("scope/{}", entry.key).starts_with(&prefix))
            .collect();
        entries.sort_by(|left, right| left.key.cmp(&right.key));
        let mut xml = format!(
            "<ListVersionsResult><Prefix>{}</Prefix><IsTruncated>false</IsTruncated>",
            xml_escape(&prefix)
        );
        for entry in entries {
            if entry.delete_marker {
                write!(
                    xml,
                    "<DeleteMarker><Key>scope/{}</Key><VersionId>{}</VersionId><IsLatest>{}</IsLatest><LastModified>{}</LastModified></DeleteMarker>",
                    xml_escape(&entry.key),
                    xml_escape(&entry.version_id),
                    entry.is_latest,
                    iso8601(entry.modified)
                )
                .unwrap();
            } else {
                write!(
                    xml,
                    "<Version><Key>scope/{}</Key><VersionId>{}</VersionId><IsLatest>{}</IsLatest><LastModified>{}</LastModified><ETag>\"version\"</ETag><Size>{}</Size></Version>",
                    xml_escape(&entry.key),
                    xml_escape(&entry.version_id),
                    entry.is_latest,
                    iso8601(entry.modified),
                    entry.byte_len
                )
                .unwrap();
            }
        }
        xml.push_str("</ListVersionsResult>");
        Reply::xml(xml)
    }
}

fn versioning(state: VersioningState) -> Reply {
    match state {
        VersioningState::Unknown | VersioningState::Disabled => {
            Reply::xml("<VersioningConfiguration/>".into())
        }
        VersioningState::Enabled => Reply::xml(
            "<VersioningConfiguration><Status>Enabled</Status></VersioningConfiguration>".into(),
        ),
        VersioningState::Suspended => Reply::xml(
            "<VersioningConfiguration><Status>Suspended</Status></VersioningConfiguration>".into(),
        ),
    }
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn iso8601(epoch: u64) -> String {
    let date = OffsetDateTime::from_unix_timestamp(i64::try_from(epoch).unwrap()).unwrap();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
        date.year(),
        u8::from(date.month()),
        date.day(),
        date.hour(),
        date.minute(),
        date.second()
    )
}

fn http_date(epoch: u64) -> String {
    let date = OffsetDateTime::from_unix_timestamp(i64::try_from(epoch).unwrap()).unwrap();
    let weekdays = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let weekday = weekdays[usize::from(date.weekday().number_from_monday()) - 1];
    let month = months[usize::from(u8::from(date.month())) - 1];
    format!(
        "{weekday}, {:02} {month} {:04} {:02}:{:02}:{:02} GMT",
        date.day(),
        date.year(),
        date.hour(),
        date.minute(),
        date.second()
    )
}
