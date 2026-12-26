use crate::fixture::{self, Device};
use crate::harness::{self, Fixture, TestClock};
use echo_core::application::object_store::identity::Evidence;
use echo_core::application::object_store::incremental::{
    ImportError, ImportItem, ImportOutcome, TransferReport,
};
use echo_core::application::ports::object_store::claims::{
    ClaimGuard, OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::domain::object_store::{Digest, Resource};
use echo_object_store::{S3Client, UploadPolicy};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub struct Files<'a> {
    client: &'a S3Client,
    paths: BTreeMap<Digest, PathBuf>,
    controls: BTreeMap<Digest, harness::Control>,
    pub calls: usize,
}

impl<'a> Files<'a> {
    pub const fn new(client: &'a S3Client, paths: BTreeMap<Digest, PathBuf>) -> Self {
        Self {
            client,
            paths,
            controls: BTreeMap::new(),
            calls: 0,
        }
    }
}

impl OriginalTransfer for Files<'_> {
    fn transfer(
        &mut self,
        resource: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal> {
        self.calls += 1;
        let path = self
            .paths
            .get(&resource.digest)
            .ok_or(StoreError::Missing)?;
        let control = self.controls.entry(resource.digest).or_default();
        let mut transfer = echo_object_store::FileTransfer::new(self.client, path, control)
            .with_policy(UploadPolicy::default());
        transfer.transfer(resource, guard)
    }
}

pub fn paths(entries: &[(&[u8], PathBuf)]) -> BTreeMap<Digest, PathBuf> {
    entries
        .iter()
        .map(|(bytes, path)| (Digest::of(bytes), path.clone()))
        .collect()
}

pub fn transfer_import(
    fixture: &Fixture,
    device: &Device,
    clock: &TestClock,
    evidence: &Evidence,
    items: &[ImportItem],
    state: &mut echo_core::application::object_store::claims::TransferState,
    files: &mut Files<'_>,
) -> Result<TransferReport, ImportError> {
    let upload = fixture.claims(clock, device.writer_id);
    let publisher = device.publisher(&fixture.writer);
    let import = fixture::import(device, fixture, &fixture.writer, &upload, &publisher);
    import.transfer(state, evidence, items, files)
}

pub fn publish_import(
    fixture: &Fixture,
    device: &Device,
    clock: &TestClock,
    evidence: &Evidence,
    items: &[ImportItem],
) -> Result<ImportOutcome, ImportError> {
    let upload = fixture.claims(clock, device.writer_id);
    let publisher = device.publisher(&fixture.writer);
    let import = fixture::import(device, fixture, &fixture.writer, &upload, &publisher);
    import.publish(evidence, items, device.device_id())
}

pub fn freeze_import(
    fixture: &Fixture,
    device: &Device,
    clock: &TestClock,
    evidence: &Evidence,
    items: &[ImportItem],
) -> Result<ImportOutcome, ImportError> {
    let upload = fixture.claims(clock, device.writer_id);
    let publisher = device.publisher(&fixture.writer);
    let import = fixture::import(device, fixture, &fixture.writer, &upload, &publisher);
    import.freeze(evidence, items, device.device_id())
}

pub fn run_import(
    fixture: &Fixture,
    device: &Device,
    clock: &TestClock,
    evidence: &Evidence,
    items: &[ImportItem],
    state: &mut echo_core::application::object_store::claims::TransferState,
    files: &mut Files<'_>,
) -> Result<ImportOutcome, ImportError> {
    let upload = fixture.claims(clock, device.writer_id);
    let publisher = device.publisher(&fixture.writer);
    let import = fixture::import(device, fixture, &fixture.writer, &upload, &publisher);
    import.run(state, evidence, items, files, device.device_id())
}

pub fn claim_creates(requests: &[harness::server::Request]) -> Vec<&harness::server::Request> {
    harness::put_claims(requests)
        .into_iter()
        .filter(|request| {
            request
                .headers
                .get("if-none-match")
                .is_some_and(|value| value == "*")
        })
        .collect()
}

pub fn claim_updates(requests: &[harness::server::Request]) -> Vec<&harness::server::Request> {
    harness::put_claims(requests)
        .into_iter()
        .filter(|request| request.headers.contains_key("if-match"))
        .collect()
}

pub fn claim_gets(requests: &[harness::server::Request]) -> Vec<&harness::server::Request> {
    requests
        .iter()
        .filter(|request| request.method == "GET" && request.key.starts_with("claims/"))
        .collect()
}

pub fn blob_heads(requests: &[harness::server::Request]) -> Vec<&harness::server::Request> {
    requests
        .iter()
        .filter(|request| request.method == "HEAD" && request.key.starts_with("blobs/"))
        .collect()
}

pub fn blob_requests(requests: &[harness::server::Request]) -> usize {
    harness::blob_puts(requests).len() + harness::blob_gets(requests).len()
}

pub fn assert_single_audio(fixture: &Fixture, bytes: &[u8], shared_song: uuid::Uuid) {
    let digest = Digest::of(bytes);
    assert_eq!(
        fixture::catalog_resources(fixture),
        vec![(digest, vec![shared_song], bytes.len() as u64)]
    );
    assert_eq!(fixture::catalog_songs(fixture), vec![shared_song]);
    let resource = harness::resource(fixture.space, bytes);
    assert_eq!(
        fixture
            .server
            .get(&harness::blob_key_of(&resource))
            .unwrap(),
        bytes
    );
    assert_eq!(fixture::blob_keys(fixture).len(), 1);
}
