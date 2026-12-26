//! Shared fixtures for upload claim tests: verified writer client, published
//! shared root, controllable monotonic/wall clock and conditional wrappers.
#![allow(dead_code)]
#[path = "../support/upload_server.rs"]
pub mod server;

use echo_core::application::object_store::claims::{ClaimPolicy, UploadClaims};
use echo_core::application::ports::object_store::claims::{
    ClaimStore, ObservedClaim, OriginalMetadata,
};
use echo_core::application::ports::object_store::{
    Condition, StoreError, StoreResult, VersionStore,
};
use echo_core::application::ports::Clock;
use echo_core::domain::object_store::claims::new_claim;
use echo_core::domain::object_store::{
    blob_key, claim_key, Claim, ClaimState, Digest, Document, Head, MaintenancePurpose, Mode,
    Resource, ResourceKind,
};
use echo_object_store::{
    FileTransfer, S3Client, TransferCapabilities, UploadCheckpoint, UploadControl, UploadPolicy,
};
use server::Server;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, SystemTime};
use tempfile::NamedTempFile;
use uuid::Uuid;

pub const PART: usize = 5 * 1024 * 1024;
pub const MULTI: UploadPolicy = UploadPolicy {
    single_put_limit: 0,
    part_size: PART,
};

#[derive(Clone)]
pub struct TestClock {
    monotonic: Arc<AtomicU64>,
    wall_calls: Arc<AtomicUsize>,
    wall_offset: i64,
}

impl TestClock {
    pub fn new(wall_offset: i64) -> Self {
        Self {
            monotonic: Arc::new(AtomicU64::new(0)),
            wall_calls: Arc::new(AtomicUsize::new(0)),
            wall_offset,
        }
    }

    pub fn advance(&self, duration: Duration) {
        self.monotonic.fetch_add(
            u64::try_from(duration.as_nanos()).unwrap(),
            Ordering::SeqCst,
        );
    }

    pub fn advance_secs(&self, seconds: u64) {
        self.advance(Duration::from_secs(seconds));
    }

    pub fn wall_calls(&self) -> usize {
        self.wall_calls.load(Ordering::SeqCst)
    }
}

impl Clock for TestClock {
    fn now_monotonic(&self) -> Duration {
        Duration::from_nanos(self.monotonic.load(Ordering::SeqCst))
    }

    fn now_wall(&self) -> SystemTime {
        self.wall_calls.fetch_add(1, Ordering::SeqCst);
        let base = 2_000_000_000_i64 + self.wall_offset;
        SystemTime::UNIX_EPOCH + Duration::from_secs(base.max(0).cast_unsigned())
    }
}

#[derive(Default)]
pub struct Control {
    pub saved: Option<Vec<u8>>,
    pub stop: Option<StoreError>,
    pub stop_after_part: Option<StoreError>,
    pub tick: Option<(TestClock, Duration)>,
    pub tick_on_part: Option<(TestClock, Duration)>,
    pub on_part: Option<Box<dyn FnMut()>>,
    ticked: bool,
}

impl Control {
    pub fn stopped(stop: StoreError) -> Self {
        Self {
            stop: Some(stop),
            ..Self::default()
        }
    }

    pub fn ticking(clock: &TestClock, duration: Duration) -> Self {
        Self {
            tick: Some((clock.clone(), duration)),
            ..Self::default()
        }
    }

    pub fn tick_on_part(clock: &TestClock, duration: Duration) -> Self {
        Self {
            tick_on_part: Some((clock.clone(), duration)),
            ..Self::default()
        }
    }

    pub fn on_part(callback: impl FnMut() + 'static) -> Self {
        Self {
            on_part: Some(Box::new(callback)),
            ..Self::default()
        }
    }
}

impl UploadControl for Control {
    fn check(&mut self) -> StoreResult<()> {
        if !self.ticked {
            if let Some((clock, duration)) = &self.tick {
                clock.advance(*duration);
                self.ticked = true;
            }
        }
        self.stop.map_or(Ok(()), Err)
    }

    fn load(&mut self) -> StoreResult<Option<UploadCheckpoint>> {
        Ok(self
            .saved
            .as_ref()
            .map(|bytes| serde_json::from_slice(bytes).unwrap()))
    }

    fn replace(&mut self, checkpoint: Option<&UploadCheckpoint>) -> StoreResult<()> {
        if let Some(saved) = checkpoint {
            let parts = serde_json::to_value(saved).unwrap()["parts"]
                .as_array()
                .unwrap()
                .len();
            if parts == 1 {
                if let Some(stop) = self.stop_after_part.take() {
                    self.stop = Some(stop);
                }
                if !self.ticked {
                    if let Some((clock, duration)) = &self.tick_on_part {
                        clock.advance(*duration);
                        self.ticked = true;
                    }
                }
                if let Some(callback) = self.on_part.as_mut() {
                    callback();
                }
            }
        }
        self.saved = checkpoint.map(|saved| serde_json::to_vec(saved).unwrap());
        Ok(())
    }
}

pub struct Fixture {
    pub server: Server,
    pub writer: S3Client,
    pub library_id: Uuid,
    pub writer_id: Uuid,
    pub space: Uuid,
    pub head: Head,
    pub root_token: String,
    pub capabilities: TransferCapabilities,
}

impl Fixture {
    fn build(allow_claim_delete: bool, shared: bool) -> Self {
        let server = Server::new();
        server.allow_writer_claim_deletes(allow_claim_delete);
        let mut writer = server.client();
        let capabilities = writer.verify_transfer_contract(&server.cleanup()).unwrap();
        let library_id = Uuid::new_v4();
        let writer_id = Uuid::new_v4();
        let initial = Head::initial(library_id, writer_id);
        let token = writer.publish(Condition::Create, &initial).unwrap();
        let (head, root_token, space) = if shared {
            let mut normal = initial.next().unwrap();
            normal.mode = Mode::Normal;
            normal.initial_publish.complete = true;
            let root_token = writer.publish(Condition::Match(&token), &normal).unwrap();
            let space = normal.resource_space_id;
            (normal, root_token, space)
        } else {
            let space = initial.resource_space_id;
            (initial, token, space)
        };
        server.reset_log();
        Self {
            server,
            writer,
            library_id,
            writer_id,
            space,
            head,
            root_token,
            capabilities,
        }
    }

    pub fn shared() -> Self {
        Self::build(false, true)
    }

    pub fn shared_with_claim_delete() -> Self {
        Self::build(true, true)
    }

    pub fn initial() -> Self {
        Self::build(false, false)
    }

    pub fn claims<'a>(&'a self, clock: &'a TestClock, writer_id: Uuid) -> UploadClaims<'a> {
        UploadClaims::new(
            &self.writer,
            &self.writer,
            clock,
            self.library_id,
            writer_id,
        )
    }

    pub fn claims_with_policy<'a>(
        &'a self,
        clock: &'a TestClock,
        writer_id: Uuid,
        policy: ClaimPolicy,
    ) -> UploadClaims<'a> {
        self.claims(clock, writer_id).with_policy(policy)
    }

    pub fn seed_claim(&self, claim: &Claim) -> String {
        let key = claim_key(claim.resource_space_id, claim.digest);
        self.server.seed(&key, &claim.encode().unwrap());
        self.server.etag(&key).unwrap()
    }

    pub fn publish_head(&mut self, next: Head) -> String {
        let token = self
            .writer
            .publish(Condition::Match(&self.root_token), &next)
            .unwrap();
        self.head = next;
        self.root_token.clone_from(&token);
        self.space = self.head.resource_space_id;
        token
    }

    pub fn enter_maintenance(&mut self) -> Head {
        let next = self
            .head
            .enter_maintenance(Uuid::new_v4(), MaintenancePurpose::Cleanup)
            .unwrap();
        self.publish_head(next.clone());
        next
    }

    pub fn exit_maintenance(&mut self) -> Head {
        let next = self.head.exit_maintenance().unwrap();
        self.publish_head(next.clone());
        next
    }
}

pub fn resource(space: Uuid, bytes: &[u8]) -> Resource {
    Resource {
        digest: Digest::of(bytes),
        byte_len: bytes.len() as u64,
        resource_space_id: space,
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![Uuid::new_v4()],
    }
}

pub fn write_file(bytes: &[u8]) -> NamedTempFile {
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), bytes).unwrap();
    file
}

pub fn original(space: Uuid, bytes: &[u8]) -> (NamedTempFile, Resource) {
    (write_file(bytes), resource(space, bytes))
}

pub fn claim_for(
    fixture: &Fixture,
    resource: &Resource,
    writer_id: Uuid,
    attempt_id: Uuid,
    ttl_seconds: u32,
) -> Claim {
    new_claim(
        fixture.library_id,
        resource.resource_space_id,
        resource.digest,
        resource.byte_len,
        writer_id,
        attempt_id,
        ttl_seconds,
    )
    .unwrap()
}

pub fn completed_claim(
    fixture: &Fixture,
    resource: &Resource,
    writer_id: Uuid,
    attempt_id: Uuid,
    etag: &str,
) -> Claim {
    let held = claim_for(fixture, resource, writer_id, attempt_id, 30);
    echo_core::domain::object_store::claims::complete_claim(&held, etag.to_owned()).unwrap()
}

pub fn claim_key_of(resource: &Resource) -> String {
    claim_key(resource.resource_space_id, resource.digest)
}

pub fn blob_key_of(resource: &Resource) -> String {
    blob_key(resource.resource_space_id, resource.digest)
}

pub const fn policy(ttl: u32, renew: u64, margin: u64, backoff: u64) -> ClaimPolicy {
    ClaimPolicy {
        ttl_seconds: ttl,
        renew_interval: Duration::from_secs(renew),
        takeover_margin: Duration::from_secs(margin),
        wait_backoff: Duration::from_secs(backoff),
    }
}

pub fn transfer_with<'a>(
    client: &'a S3Client,
    path: &'a Path,
    policy: UploadPolicy,
    control: &'a mut Control,
) -> FileTransfer<'a> {
    FileTransfer::new(client, path, control).with_policy(policy)
}

pub fn assert_complete(fixture: &Fixture, resource: &Resource, writer_id: Uuid) -> Claim {
    let bytes = fixture
        .server
        .get(&claim_key_of(resource))
        .expect("claim exists");
    let claim = Claim::decode(&bytes).unwrap();
    assert!(matches!(claim.state, ClaimState::Complete { .. }));
    assert_eq!(claim.writer_id, writer_id);
    assert_eq!(claim.library_id, fixture.library_id);
    assert_eq!(claim.resource_space_id, resource.resource_space_id);
    assert_eq!(claim.digest, resource.digest);
    assert_eq!(claim.byte_len, resource.byte_len);
    claim
}

pub fn assert_claim_state(fixture: &Fixture, resource: &Resource, expected: &ClaimState) -> Claim {
    let bytes = fixture
        .server
        .get(&claim_key_of(resource))
        .expect("claim exists");
    let claim = Claim::decode(&bytes).unwrap();
    assert_eq!(&claim.state, expected);
    claim
}

pub fn assert_no_claim_requests(requests: &[server::Request]) {
    assert!(
        !requests.iter().any(|r| r.key.starts_with("claims/")),
        "unexpected claim request: {requests:?}"
    );
}

pub fn put_claims(requests: &[server::Request]) -> Vec<&server::Request> {
    requests
        .iter()
        .filter(|r| r.method == "PUT" && r.key.starts_with("claims/"))
        .collect()
}

pub fn blob_puts(requests: &[server::Request]) -> Vec<&server::Request> {
    requests
        .iter()
        .filter(|r| r.method == "PUT" && r.key.starts_with("blobs/"))
        .collect()
}

pub fn delete_claims(requests: &[server::Request]) -> Vec<&server::Request> {
    requests
        .iter()
        .filter(|r| r.method == "DELETE" && r.key.starts_with("claims/"))
        .collect()
}

pub fn blob_gets(requests: &[server::Request]) -> Vec<&server::Request> {
    requests
        .iter()
        .filter(|r| r.method == "GET" && r.key.starts_with("blobs/"))
        .collect()
}

#[derive(Clone, Copy)]
pub enum BarrierOp {
    Create,
    Replace,
}

pub struct BarrierClaims<'a> {
    inner: &'a S3Client,
    barrier: Arc<Barrier>,
    op: BarrierOp,
    armed: AtomicBool,
}

impl<'a> BarrierClaims<'a> {
    pub const fn new(inner: &'a S3Client, barrier: Arc<Barrier>, op: BarrierOp) -> Self {
        Self {
            inner,
            barrier,
            op,
            armed: AtomicBool::new(true),
        }
    }

    fn wait(&self) {
        if self.armed.swap(false, Ordering::SeqCst) {
            self.barrier.wait();
        }
    }
}

impl ClaimStore for BarrierClaims<'_> {
    fn read_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
    ) -> StoreResult<Option<ObservedClaim>> {
        self.inner.read_claim(resource_space_id, digest)
    }

    fn create_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        claim: &Claim,
    ) -> StoreResult<String> {
        if matches!(self.op, BarrierOp::Create) {
            self.wait();
        }
        self.inner.create_claim(resource_space_id, digest, claim)
    }

    fn replace_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        expected: &str,
        claim: &Claim,
    ) -> StoreResult<String> {
        if matches!(self.op, BarrierOp::Replace) {
            self.wait();
        }
        self.inner
            .replace_claim(resource_space_id, digest, expected, claim)
    }

    fn delete_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        token: &str,
    ) -> StoreResult<()> {
        self.inner.delete_claim(resource_space_id, digest, token)
    }

    fn head_original(&self, resource: &Resource) -> StoreResult<Option<OriginalMetadata>> {
        self.inner.head_original(resource)
    }
}

pub struct HookClaims<'a> {
    inner: &'a S3Client,
    on_complete: Mutex<Option<Box<dyn FnMut() + Send + 'a>>>,
}

impl<'a> HookClaims<'a> {
    pub fn on_complete(inner: &'a S3Client, callback: impl FnMut() + Send + 'a) -> Self {
        Self {
            inner,
            on_complete: Mutex::new(Some(Box::new(callback))),
        }
    }
}

impl ClaimStore for HookClaims<'_> {
    fn read_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
    ) -> StoreResult<Option<ObservedClaim>> {
        self.inner.read_claim(resource_space_id, digest)
    }

    fn create_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        claim: &Claim,
    ) -> StoreResult<String> {
        self.inner.create_claim(resource_space_id, digest, claim)
    }

    fn replace_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        expected: &str,
        claim: &Claim,
    ) -> StoreResult<String> {
        if matches!(claim.state, ClaimState::Complete { .. }) {
            let callback = self.on_complete.lock().unwrap().take();
            if let Some(mut callback) = callback {
                callback();
            }
        }
        self.inner
            .replace_claim(resource_space_id, digest, expected, claim)
    }

    fn delete_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        token: &str,
    ) -> StoreResult<()> {
        self.inner.delete_claim(resource_space_id, digest, token)
    }

    fn head_original(&self, resource: &Resource) -> StoreResult<Option<OriginalMetadata>> {
        self.inner.head_original(resource)
    }
}

pub struct RecordingClaims<'a> {
    inner: &'a S3Client,
    pub created: Mutex<Vec<Claim>>,
    pub replaced: Mutex<Vec<(String, Claim)>>,
    pub deleted: Mutex<Vec<(Uuid, Digest, String)>>,
}

impl<'a> RecordingClaims<'a> {
    pub const fn new(inner: &'a S3Client) -> Self {
        Self {
            inner,
            created: Mutex::new(Vec::new()),
            replaced: Mutex::new(Vec::new()),
            deleted: Mutex::new(Vec::new()),
        }
    }
}

impl ClaimStore for RecordingClaims<'_> {
    fn read_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
    ) -> StoreResult<Option<ObservedClaim>> {
        self.inner.read_claim(resource_space_id, digest)
    }

    fn create_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        claim: &Claim,
    ) -> StoreResult<String> {
        self.created.lock().unwrap().push(claim.clone());
        self.inner.create_claim(resource_space_id, digest, claim)
    }

    fn replace_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        expected: &str,
        claim: &Claim,
    ) -> StoreResult<String> {
        self.replaced
            .lock()
            .unwrap()
            .push((expected.to_owned(), claim.clone()));
        self.inner
            .replace_claim(resource_space_id, digest, expected, claim)
    }

    fn delete_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        token: &str,
    ) -> StoreResult<()> {
        self.deleted
            .lock()
            .unwrap()
            .push((resource_space_id, digest, token.to_owned()));
        self.inner.delete_claim(resource_space_id, digest, token)
    }

    fn head_original(&self, resource: &Resource) -> StoreResult<Option<OriginalMetadata>> {
        self.inner.head_original(resource)
    }
}

pub const WALL_SKEW_A: i64 = -900_000_000;
pub const WALL_SKEW_B: i64 = 900_000_000;
