//! Loopback counting object-store stand-in.
//!
//! The server runs in its own process. Pages and content objects are written to
//! real temporary files (staging file + rename), head and claims stay in memory,
//! and every operation is counted separately. Maintenance operations enumerate
//! synthetic `head.json`, claims, objects, multipart uploads and bucket versions.
//! It is not `RustFS` and does not model S3 auth/TLS.

use super::metrics::{rusage, ObjectCounts, Rusage, ServerReport, ServerStatsResponse, Stats};
use super::wire::*;
use echo_core::application::ports::object_store::{Condition, StoreError, StoreResult};
use echo_core::domain::object_store::{
    Claim, Digest, Document, Head, PageRef, Resource, MAX_INDEX_BYTES,
};
use std::collections::HashMap;
use std::fs;
use std::io::{BufReader, BufWriter};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectKind {
    Page,
    Content,
    Other,
}

pub struct ObjectMeta {
    pub path: PathBuf,
    pub byte_len: u64,
    pub etag: String,
    pub modified_epoch_secs: Option<u64>,
    pub kind: ObjectKind,
}

pub struct StoredClaim {
    pub claim: Claim,
    pub token: String,
    pub modified_epoch_secs: Option<u64>,
}

pub struct Data {
    pub head: Option<WireSnapshot>,
    pub objects: HashMap<String, ObjectMeta>,
    pub claims: HashMap<(Uuid, Digest), StoredClaim>,
    pub uploads: Vec<WireMultipartUpload>,
    pub history_versions: Vec<WireObjectVersion>,
    pub versioning: Option<bool>,
    pub deny_claim_delete: bool,
    pub drop_publish_responses: u32,
    pub publish_barrier: Option<u32>,
    pub object_epoch_secs: Option<u64>,
    pub stats: Stats,
    pub rusage_baseline: Rusage,
    pub object_root: PathBuf,
    pub temp_root: PathBuf,
    pub staging_active: u64,
    pub inject: String,
    pub shutdown: bool,
}

pub struct State {
    pub data: Mutex<Data>,
    pub barrier: Condvar,
    addr: SocketAddr,
    shutdown: AtomicBool,
}

impl State {
    fn reset_window(&self) {
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        data.stats = Stats::default();
        data.rusage_baseline = rusage().unwrap_or_default();
    }

    fn clear_state(&self) {
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        super::server_maintenance::clear(&mut data);
    }

    fn snapshot(&self) -> ServerStatsResponse {
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stats = data.stats.clone();
        if data.inject == "counter-failure" {
            stats.claim_reads = 0;
            stats.claim_creates = 0;
        }
        let now = rusage().unwrap_or_default();
        ServerStatsResponse {
            stats,
            window_rusage: Rusage::between(data.rusage_baseline, now),
            process_rusage: now,
            object_counts: object_counts(&data),
            inject: data.inject.clone(),
        }
    }
}

fn object_counts(data: &Data) -> ObjectCounts {
    let mut counts = ObjectCounts {
        claims: u64::try_from(data.claims.len()).unwrap_or(u64::MAX),
        ..ObjectCounts::default()
    };
    for (key, object) in &data.objects {
        counts.total = counts.total.saturating_add(1);
        counts.bytes = counts.bytes.saturating_add(object.byte_len);
        if key.starts_with("pages/") {
            counts.pages = counts.pages.saturating_add(1);
        } else if key.starts_with("blobs/") {
            counts.contents = counts.contents.saturating_add(1);
        }
    }
    if let Some(snapshot) = &data.head {
        counts.head_present = true;
        counts.head_version = Some(snapshot.head.version);
        counts.head_mode = Some(format!("{:?}", snapshot.head.mode));
        counts.initial_complete = Some(snapshot.head.initial_publish.complete);
    }
    counts
}

pub fn temp_file(data: &Data) -> PathBuf {
    data.temp_root.join(format!("{}.part", Uuid::new_v4()))
}

fn object_path(data: &Data, key: &str) -> PathBuf {
    let name = Digest::of(key.as_bytes()).to_string();
    data.object_root.join(&name[..2]).join(name)
}

pub fn write_object(
    data: &mut Data,
    key: &str,
    bytes: &[u8],
    kind: ObjectKind,
    etag: String,
    modified_epoch_secs: Option<u64>,
) -> StoreResult<String> {
    if data.objects.contains_key(key) {
        return Err(StoreError::Changed);
    }
    let final_path = object_path(data, key);
    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent).map_err(|_| StoreError::Unavailable)?;
    }
    let staging = temp_file(data);
    fs::write(&staging, bytes).map_err(|_| StoreError::Unavailable)?;
    let len = u64::try_from(bytes.len()).map_err(|_| StoreError::Invalid)?;
    data.stats.server_staging_writes = data.stats.server_staging_writes.saturating_add(1);
    data.stats.server_staging_bytes = data.stats.server_staging_bytes.saturating_add(len);
    data.staging_active = data.staging_active.saturating_add(len);
    if data.staging_active > data.stats.server_staging_peak_bytes {
        data.stats.server_staging_peak_bytes = data.staging_active;
    }
    let renamed = fs::rename(&staging, &final_path);
    data.staging_active = data.staging_active.saturating_sub(len);
    if renamed.is_err() {
        let _ = fs::remove_file(&staging);
        return Err(StoreError::Unavailable);
    }
    data.stats.server_disk_write_bytes = data.stats.server_disk_write_bytes.saturating_add(len);
    data.objects.insert(
        key.to_owned(),
        ObjectMeta {
            path: final_path,
            byte_len: len,
            etag: etag.clone(),
            modified_epoch_secs,
            kind,
        },
    );
    Ok(etag)
}

pub fn read_object(data: &mut Data, key: &str) -> StoreResult<(Vec<u8>, String)> {
    let (path, len, etag, _kind) = {
        let object = data.objects.get(key).ok_or(StoreError::Missing)?;
        (
            object.path.clone(),
            object.byte_len,
            object.etag.clone(),
            object.kind,
        )
    };
    let bytes = fs::read(&path).map_err(|_| StoreError::Unavailable)?;
    if u64::try_from(bytes.len()).ok() != Some(len) {
        return Err(StoreError::Invalid);
    }
    data.stats.server_disk_read_bytes = data.stats.server_disk_read_bytes.saturating_add(len);
    Ok((bytes, etag))
}

fn counted(op: u8) -> bool {
    (OP_HEAD..=OP_HEAD_ORIGINAL).contains(&op) || (OP_LIST_OBJECTS..=OP_LIST_VERSIONS).contains(&op)
}

fn dispatch(state: &State, op: u8, meta: &[u8], body: &[u8]) -> Result<(Vec<u8>, Vec<u8>), u8> {
    let mut data = state
        .data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if counted(op) {
        data.stats.total_requests = data.stats.total_requests.saturating_add(1);
    }
    let result: StoreResult<(Vec<u8>, Vec<u8>)> = match op {
        OP_HEAD => head(&mut data, meta),
        OP_PUBLISH => {
            let result = publish(&mut data, meta);
            if result.is_ok() && data.drop_publish_responses > 0 {
                data.drop_publish_responses -= 1;
                drop(data);
                return Err(STATUS_DROP);
            }
            result
        }
        OP_PAGE => page(&mut data, meta),
        OP_CREATE_PAGE => create_page(&mut data, meta, body),
        OP_CONTENT_OPEN => content_open(&mut data, meta),
        OP_CONTENT_CREATE => content_create(&mut data, meta, body),
        OP_READ_CLAIM => read_claim(&mut data, meta),
        OP_CREATE_CLAIM => create_claim(&mut data, meta),
        OP_REPLACE_CLAIM => replace_claim(&mut data, meta),
        OP_DELETE_CLAIM => delete_claim(&mut data, meta),
        OP_HEAD_ORIGINAL => head_original(&mut data, meta),
        OP_LIST_OBJECTS | OP_HEAD_OBJECT | OP_READ_OBJECT | OP_DELETE_OBJECT
        | OP_LIST_MULTIPART | OP_LIST_VERSIONS | OP_CONFIG | OP_SEED_OBJECT | OP_SEED_UPLOAD
        | OP_SEED_VERSION | OP_ARM_DROP_PUBLISH => {
            super::server_maintenance::dispatch(&mut data, op, meta, body)
        }
        _ => return Err(STATUS_INVALID),
    };
    drop(data);
    match result {
        Ok((meta, body)) => Ok((meta, body)),
        Err(error) => Err(status_for_store_error(error)),
    }
}

fn decode_req<T: serde::de::DeserializeOwned>(meta: &[u8]) -> StoreResult<T> {
    decode(meta).map_err(|_| StoreError::Invalid)
}

fn head(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: HeadReq = decode_req(meta)?;
    data.stats.head_gets = data.stats.head_gets.saturating_add(1);
    if request.known.is_some() {
        data.stats.conditional_head_gets = data.stats.conditional_head_gets.saturating_add(1);
    }
    let Some(snapshot) = &data.head else {
        data.stats.head_missing = data.stats.head_missing.saturating_add(1);
        return Err(StoreError::Missing);
    };
    if request.known.as_deref() == Some(snapshot.token.as_str()) {
        data.stats.head_unchanged = data.stats.head_unchanged.saturating_add(1);
        return Ok((encode(&Option::<WireSnapshot>::None), Vec::new()));
    }
    Ok((encode(&Some(snapshot.clone())), Vec::new()))
}

fn publish(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: PublishReq = decode_req(meta)?;
    data.stats.root_writes = data.stats.root_writes.saturating_add(1);
    match &request.condition {
        WireCondition::Create => {
            if data.head.is_some() {
                data.stats.root_writes_changed = data.stats.root_writes_changed.saturating_add(1);
                return Err(StoreError::Changed);
            }
            request.candidate.validate().map_err(StoreError::Protocol)?;
        }
        WireCondition::Match(token) => {
            let Some(current) = &data.head else {
                data.stats.root_writes_changed = data.stats.root_writes_changed.saturating_add(1);
                return Err(StoreError::Changed);
            };
            if current.token != *token {
                data.stats.root_writes_changed = data.stats.root_writes_changed.saturating_add(1);
                return Err(StoreError::Changed);
            }
            current
                .head
                .validate_successor(&request.candidate)
                .map_err(StoreError::Protocol)?;
        }
    }
    let encoded = request.candidate.encode().map_err(StoreError::Protocol)?;
    let token = Digest::of(&encoded).to_string();
    data.stats.root_write_bytes = data
        .stats
        .root_write_bytes
        .saturating_add(u64::try_from(encoded.len()).unwrap_or(u64::MAX));
    data.stats.root_write_hashed_bytes = data
        .stats
        .root_write_hashed_bytes
        .saturating_add(u64::try_from(encoded.len()).unwrap_or(u64::MAX));
    data.head = Some(WireSnapshot {
        head: request.candidate,
        token: token.clone(),
    });
    data.stats.root_writes_ok = data.stats.root_writes_ok.saturating_add(1);
    Ok((encode(&token), Vec::new()))
}

fn page(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: PageReq = decode_req(meta)?;
    data.stats.page_gets = data.stats.page_gets.saturating_add(1);
    let (bytes, _) = read_object(data, &request.reference.key)?;
    data.stats.page_get_bytes = data
        .stats
        .page_get_bytes
        .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    Ok((Vec::new(), bytes))
}

fn create_page(data: &mut Data, meta: &[u8], body: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: PageReq = decode_req(meta)?;
    data.stats.page_puts = data.stats.page_puts.saturating_add(1);
    request
        .reference
        .validate(MAX_INDEX_BYTES)
        .map_err(StoreError::Protocol)?;
    if request.reference.byte_len != body.len() || request.reference.digest != Digest::of(body) {
        return Err(StoreError::Invalid);
    }
    data.stats.page_put_hashed_bytes = data
        .stats
        .page_put_hashed_bytes
        .saturating_add(u64::try_from(body.len()).unwrap_or(u64::MAX));
    let modified = Some(
        data.object_epoch_secs
            .unwrap_or_else(super::metrics::wall_unix_seconds),
    );
    let result = write_object(
        data,
        &request.reference.key,
        body,
        ObjectKind::Page,
        request.reference.digest.to_string(),
        modified,
    );
    match result {
        Ok(_) => {
            data.stats.page_put_bytes = data
                .stats
                .page_put_bytes
                .saturating_add(u64::try_from(body.len()).unwrap_or(u64::MAX));
            Ok((Vec::new(), Vec::new()))
        }
        Err(error) => Err(error),
    }
}

fn content_open(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: ContentOpenReq = decode_req(meta)?;
    data.stats.content_opens = data.stats.content_opens.saturating_add(1);
    let key = request.resource.key();
    let (bytes, etag) = match read_object(data, &key) {
        Ok(value) => value,
        Err(StoreError::Missing) => {
            data.stats.content_open_missing = data.stats.content_open_missing.saturating_add(1);
            return Err(StoreError::Missing);
        }
        Err(error) => return Err(error),
    };
    let offset = match &request.start {
        WireStart::Beginning => 0usize,
        WireStart::Resume { offset, token } => {
            if *token != etag || *offset >= bytes.len() as u64 {
                return Err(StoreError::Changed);
            }
            usize::try_from(*offset).map_err(|_| StoreError::Invalid)?
        }
    };
    let remaining = bytes[offset..].to_vec();
    data.stats.content_open_bytes = data
        .stats
        .content_open_bytes
        .saturating_add(u64::try_from(remaining.len()).unwrap_or(u64::MAX));
    Ok((encode(&etag), remaining))
}

fn content_create(data: &mut Data, meta: &[u8], body: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let resource: Resource = decode_req(meta)?;
    data.stats.content_creates = data.stats.content_creates.saturating_add(1);
    let len = u64::try_from(body.len()).map_err(|_| StoreError::Invalid)?;
    if len != resource.byte_len || Digest::of(body) != resource.digest {
        return Err(StoreError::Invalid);
    }
    data.stats.content_create_hashed_bytes =
        data.stats.content_create_hashed_bytes.saturating_add(len);
    let modified = Some(
        data.object_epoch_secs
            .unwrap_or_else(super::metrics::wall_unix_seconds),
    );
    match write_object(
        data,
        &resource.key(),
        body,
        ObjectKind::Content,
        resource.digest.to_string(),
        modified,
    ) {
        Ok(etag) => {
            data.stats.content_upload_bytes = data.stats.content_upload_bytes.saturating_add(len);
            Ok((encode(&etag), Vec::new()))
        }
        Err(StoreError::Changed) => {
            data.stats.content_create_changed = data.stats.content_create_changed.saturating_add(1);
            Err(StoreError::Changed)
        }
        Err(error) => Err(error),
    }
}

const fn claim_key_of(space: Uuid, digest: Digest) -> (Uuid, Digest) {
    (space, digest)
}

fn read_claim(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: ClaimKey = decode_req(meta)?;
    data.stats.claim_reads = data.stats.claim_reads.saturating_add(1);
    let observed = data
        .claims
        .get(&claim_key_of(request.space, request.digest))
        .map(|stored| WireObserved {
            claim: stored.claim.clone(),
            token: stored.token.clone(),
        });
    if let Some(observed) = &observed {
        let bytes = observed.claim.encode().map_err(StoreError::Protocol)?;
        data.stats.claim_bytes_read = data
            .stats
            .claim_bytes_read
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    }
    Ok((encode(&observed), Vec::new()))
}

fn create_claim(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: CreateClaimReq = decode_req(meta)?;
    data.stats.claim_creates = data.stats.claim_creates.saturating_add(1);
    let key = claim_key_of(request.space, request.digest);
    if data.claims.contains_key(&key) {
        return Err(StoreError::Changed);
    }
    let bytes = request.claim.encode().map_err(StoreError::Protocol)?;
    let token = Digest::of(&bytes).to_string();
    data.stats.claim_bytes_written = data
        .stats
        .claim_bytes_written
        .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    data.stats.claim_hashed_bytes = data
        .stats
        .claim_hashed_bytes
        .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    let modified = Some(
        data.object_epoch_secs
            .unwrap_or_else(super::metrics::wall_unix_seconds),
    );
    data.claims.insert(
        key,
        StoredClaim {
            claim: request.claim,
            token: token.clone(),
            modified_epoch_secs: modified,
        },
    );
    Ok((encode(&token), Vec::new()))
}

fn replace_claim(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: ReplaceClaimReq = decode_req(meta)?;
    data.stats.claim_replaces = data.stats.claim_replaces.saturating_add(1);
    let key = claim_key_of(request.space, request.digest);
    let Some(current) = data.claims.get(&key) else {
        return Err(StoreError::Changed);
    };
    if current.token != request.expected {
        return Err(StoreError::Changed);
    }
    let bytes = request.claim.encode().map_err(StoreError::Protocol)?;
    let token = Digest::of(&bytes).to_string();
    data.stats.claim_bytes_written = data
        .stats
        .claim_bytes_written
        .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    data.stats.claim_hashed_bytes = data
        .stats
        .claim_hashed_bytes
        .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    let modified = Some(
        data.object_epoch_secs
            .unwrap_or_else(super::metrics::wall_unix_seconds),
    );
    data.claims.insert(
        key,
        StoredClaim {
            claim: request.claim,
            token: token.clone(),
            modified_epoch_secs: modified,
        },
    );
    Ok((encode(&token), Vec::new()))
}

fn delete_claim(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: DeleteClaimReq = decode_req(meta)?;
    data.stats.claim_deletes = data.stats.claim_deletes.saturating_add(1);
    if data.deny_claim_delete {
        return Err(StoreError::Denied);
    }
    let key = claim_key_of(request.space, request.digest);
    let Some(current) = data.claims.get(&key) else {
        return Err(StoreError::Missing);
    };
    if current.token != request.token {
        return Err(StoreError::Changed);
    }
    data.claims.remove(&key);
    Ok((Vec::new(), Vec::new()))
}

fn head_original(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let resource: Resource = decode_req(meta)?;
    data.stats.original_heads = data.stats.original_heads.saturating_add(1);
    let Some(object) = data.objects.get(&resource.key()) else {
        return Ok((encode(&Option::<WireOriginalMetadata>::None), Vec::new()));
    };
    let metadata = WireOriginalMetadata {
        byte_len: object.byte_len,
        token: object.etag.clone(),
    };
    Ok((encode(&Some(metadata)), Vec::new()))
}

#[allow(clippy::significant_drop_tightening)] // Condvar wait requires holding the state mutex.
fn wait_publish_barrier(state: &State) {
    let mut data = state
        .data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(remaining) = data.publish_barrier else {
        return;
    };
    if remaining <= 1 {
        data.publish_barrier = None;
        state.barrier.notify_all();
        return;
    }
    data.publish_barrier = Some(remaining - 1);
    let deadline = Instant::now() + Duration::from_secs(30);
    while data.publish_barrier.is_some() {
        let now = Instant::now();
        if now >= deadline {
            data.publish_barrier = None;
            state.barrier.notify_all();
            break;
        }
        let (guard, timeout) = state
            .barrier
            .wait_timeout(data, deadline - now)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        data = guard;
        if timeout.timed_out() {
            data.publish_barrier = None;
            state.barrier.notify_all();
            break;
        }
    }
}

fn handle_connection(stream: TcpStream, state: &Arc<State>) {
    let _ = stream.set_nodelay(true);
    let Ok(read_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_stream);
    let mut writer = BufWriter::new(stream);
    loop {
        let Ok(Some(frame)) = read_frame(&mut reader) else {
            return;
        };
        let (op, meta, body) = frame;
        if op == OP_RESET {
            state.reset_window();
            if write_frame(&mut writer, STATUS_OK, &[], &[]).is_err() {
                return;
            }
            continue;
        }
        if op == OP_CLEAR {
            state.clear_state();
            if write_frame(&mut writer, STATUS_OK, &[], &[]).is_err() {
                return;
            }
            continue;
        }
        if op == OP_STATS {
            let response = state.snapshot();
            let bytes = encode(&response);
            if write_frame(&mut writer, STATUS_OK, &bytes, &[]).is_err() {
                return;
            }
            continue;
        }
        if op == OP_SHUTDOWN {
            let _ = write_frame(&mut writer, STATUS_OK, &[], &[]);
            state.shutdown.store(true, Ordering::SeqCst);
            state
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .shutdown = true;
            let _ = TcpStream::connect(state.addr);
            return;
        }
        if op == OP_PUBLISH {
            wait_publish_barrier(state);
        }
        match dispatch(state, op, &meta, &body) {
            Ok((meta, body)) => {
                if write_frame(&mut writer, STATUS_OK, &meta, &body).is_err() {
                    return;
                }
            }
            Err(status) => {
                if write_frame(&mut writer, status, &[], &[]).is_err() {
                    return;
                }
            }
        }
    }
}

fn write_port_file(path: &Path, port: u16) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    fs::write(path, port.to_string()).map_err(|error| error.to_string())
}

pub fn run_server() -> Result<(), String> {
    let port_file = std::env::var("ECHO_BUDGET_PORT_FILE").map_err(|_| "missing port file")?;
    let out_file = std::env::var("ECHO_BUDGET_SERVER_OUT").map_err(|_| "missing server out")?;
    let inject = std::env::var("ECHO_BUDGET_INJECT").unwrap_or_else(|_| "none".into());
    let objects = tempfile::tempdir().map_err(|error| error.to_string())?;
    let object_root = objects.path().join("objects");
    let temp_root = objects.path().join("tmp");
    fs::create_dir_all(&object_root).map_err(|error| error.to_string())?;
    fs::create_dir_all(&temp_root).map_err(|error| error.to_string())?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|error| error.to_string())?;
    let addr = listener.local_addr().map_err(|error| error.to_string())?;
    write_port_file(Path::new(&port_file), addr.port())?;
    let baseline = rusage().unwrap_or_default();
    let state = Arc::new(State {
        data: Mutex::new(Data {
            head: None,
            objects: HashMap::new(),
            claims: HashMap::new(),
            uploads: Vec::new(),
            history_versions: Vec::new(),
            versioning: None,
            deny_claim_delete: false,
            drop_publish_responses: 0,
            publish_barrier: None,
            object_epoch_secs: None,
            stats: Stats::default(),
            rusage_baseline: baseline,
            object_root,
            temp_root,
            staging_active: 0,
            inject,
            shutdown: false,
        }),
        barrier: Condvar::new(),
        addr,
        shutdown: AtomicBool::new(false),
    });
    loop {
        let Ok((stream, _)) = listener.accept() else {
            break;
        };
        if state.shutdown.load(Ordering::SeqCst) {
            drop(stream);
            break;
        }
        let shared = Arc::clone(&state);
        std::thread::spawn(move || handle_connection(stream, &shared));
    }
    let response = state.snapshot();
    let report = ServerReport {
        stats: response.stats,
        window_rusage: response.window_rusage,
        process_rusage: response.process_rusage,
        object_counts: response.object_counts,
        inject: response.inject,
        server_backend:
            "loopback counting stand-in (memory head/claims, temp-file objects/pages; not RustFS)"
                .into(),
    };
    let json = serde_json::to_string(&report).map_err(|error| error.to_string())?;
    fs::write(&out_file, &json).map_err(|error| error.to_string())?;
    println!("ECHO_BUDGET_SERVER {json}");
    drop(objects);
    Ok(())
}

// Keep imports used when compiled with warnings-as-errors.
#[allow(dead_code)]
const fn _assert_types(_: &Claim, _: &PageRef, _: &Condition<'_>, _: &Head) {}
