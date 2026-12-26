//! Shared fixture, metrics capture and verification helpers for the budget
//! scenarios. Every helper uses the real Core paths over the loopback store and
//! real local temporary files.

use super::client::{RealFiles, TcpStore};
use super::control::{
    installation, song_batch, song_record, LocalControl, LocalLibraries, LocalProjection,
};
use super::metrics::*;
use echo_core::application::object_store::identity::Evidence;
use echo_core::application::object_store::join::active_scope;
use echo_core::application::object_store::recovery::Journal;
use echo_core::application::object_store::Catalog;
use echo_core::application::ports::object_store::claims::ClaimStore;
use echo_core::application::ports::object_store::{Condition, ContentStore, Start, VersionStore};
use echo_core::application::ports::ControlPlanePort;
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::{DeviceId, LibraryId, RecordKind};
use echo_core::domain::object_store::claims::{abandon_claim, new_claim};
use echo_core::domain::object_store::identity::{Audio, Status};
use echo_core::domain::object_store::journal::{Recovery, Scope};
use echo_core::domain::object_store::writer::Installation;
use echo_core::domain::object_store::{
    Digest, Document, Head, Mode, PageRef, Record, Resource, ResourceKind,
};
use echo_core::LibraryRootId;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Cursor, Read};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const SERVER_BACKEND: &str =
    "loopback counting stand-in (memory head/claims, temp-file objects/pages; not RustFS)";

pub struct Device {
    pub root: LibraryRootId,
    pub local: LibraryId,
    pub writer_id: Uuid,
    pub control: LocalControl,
    pub files: Arc<RealFiles>,
    pub projection: LocalProjection,
    pub libraries: LocalLibraries,
    pub installation: Installation,
    pub scope: Option<Scope>,
    _dir: tempfile::TempDir,
}

impl Device {
    pub fn new(tag: u128, writer_tag: u128) -> Result<Self, String> {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let library_path = dir.path().join("library");
        fs::create_dir_all(&library_path).map_err(|error| error.to_string())?;
        let root = LibraryRootId::from_uuid(Uuid::from_u128(tag));
        let local = LibraryId::from_uuid(Uuid::from_u128(tag + 1));
        let writer_id = Uuid::from_u128(writer_tag);
        let control = LocalControl::new(local);
        let files = Arc::new(RealFiles::new(library_path.clone()));
        let libraries = LocalLibraries {
            root,
            path: library_path,
        };
        let installation = installation(root, local);
        Ok(Self {
            root,
            local,
            writer_id,
            control,
            files,
            projection: LocalProjection,
            libraries,
            installation,
            scope: None,
            _dir: dir,
        })
    }

    pub fn bind_shared(tag: u128, writer_tag: u128, head: &Head) -> Result<Self, String> {
        let mut device = Self::new(tag, writer_tag)?;
        let writer = device
            .installation
            .start(device.writer_id, head)
            .map_err(|error| format!("installation start: {error:?}"))?;
        let state = Recovery::new(device.local, writer);
        device.scope = Some(state.scope);
        let journal = device.journal()?;
        let binding = LibraryBatch::new(
            Uuid::new_v4(),
            device.local,
            ChangeOrigin::Recovery,
            Vec::new(),
        );
        journal
            .commit(None, &state, binding)
            .map_err(|error| format!("binding commit: {error}"))?;
        Ok(device)
    }

    pub fn journal(&self) -> Result<Journal<'_>, String> {
        let scope = self
            .scope
            .ok_or_else(|| "device has no active scope".to_owned())?;
        Ok(Journal {
            control: &self.control,
            projection: &self.projection,
            root: self.root,
            scope,
            installation: self.installation,
        })
    }

    pub fn active_journal(&self) -> Result<Journal<'_>, String> {
        let replay = self
            .control
            .durability()
            .ok_or_else(|| "local durability unavailable".to_owned())?
            .recover(self.root)
            .map_err(|error| format!("local recovery: {error}"))?;
        let scope = active_scope(&replay)
            .map_err(|error| format!("active scope: {error}"))?
            .ok_or_else(|| "local directory has no active scope".to_owned())?;
        Ok(Journal {
            control: &self.control,
            projection: &self.projection,
            root: self.root,
            scope,
            installation: self.installation,
        })
    }

    pub fn local_song_count(&self) -> usize {
        self.control.count_records(RecordKind::Song)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FixtureMetrics {
    pub songs: usize,
    pub audio_bytes_each: usize,
    pub audio_bytes_total: u64,
    pub files_written: u64,
    pub file_bytes_written: u64,
    pub files_read_back: u64,
    pub hash_bytes: u64,
    pub evidence_wall_ms: u64,
    pub local_manifest_batches: u64,
}

pub struct Seeded {
    pub evidence: Evidence,
    pub fixture: FixtureMetrics,
}

pub fn audio_for(index: usize, byte_len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; byte_len];
    let marker = (index as u64).to_le_bytes();
    let marker_len = bytes.len().min(marker.len());
    bytes[..marker_len].copy_from_slice(&marker[..marker_len]);
    let mut state = (index as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(0xD1B5_4A32_D192_ED03);
    for chunk in bytes[marker_len..].chunks_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let word = state.to_le_bytes();
        let take = chunk.len().min(word.len());
        chunk[..take].copy_from_slice(&word[..take]);
    }
    bytes
}

pub fn seed_local(device: &Device, songs: &[(Uuid, String, Vec<u8>)]) -> Result<Seeded, String> {
    let started = Instant::now();
    let mut records = Vec::with_capacity(songs.len());
    let mut verified = BTreeMap::new();
    let mut fixture = FixtureMetrics {
        songs: songs.len(),
        audio_bytes_each: songs.first().map_or(0, |(_, _, bytes)| bytes.len()),
        local_manifest_batches: 1,
        ..FixtureMetrics::default()
    };
    for (id, path, bytes) in songs {
        device
            .files
            .write_file(path, bytes)
            .map_err(|error| format!("write fixture original {path}: {error}"))?;
        fixture.files_written = fixture.files_written.saturating_add(1);
        fixture.file_bytes_written = fixture
            .file_bytes_written
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        let read_back = fs::read(device.files.path_of(path))
            .map_err(|error| format!("read fixture original {path}: {error}"))?;
        fixture.files_read_back = fixture.files_read_back.saturating_add(1);
        fixture.hash_bytes = fixture
            .hash_bytes
            .saturating_add(u64::try_from(read_back.len()).unwrap_or(u64::MAX));
        let digest = Digest::of(&read_back);
        if read_back != *bytes {
            return Err(format!("fixture original changed while seeding {path}"));
        }
        let byte_len = u64::try_from(read_back.len()).unwrap_or(u64::MAX);
        verified.insert(*id, Audio { digest, byte_len });
        records.push(song_record(
            *id,
            path,
            digest,
            DeviceId::from_uuid(device.writer_id),
        ));
        fixture.audio_bytes_total = fixture.audio_bytes_total.saturating_add(byte_len);
    }
    let batch = song_batch(device.local, &records);
    device
        .control
        .apply(&batch)
        .map_err(|error| format!("local manifest commit: {error}"))?;
    fixture.evidence_wall_ms = elapsed_ms(started);
    Ok(Seeded {
        evidence: Evidence {
            verified,
            uncertain: BTreeSet::new(),
        },
        fixture,
    })
}

pub fn shared_head(library_id: Uuid, writer_id: Uuid) -> Head {
    let mut head = Head::initial(library_id, writer_id);
    head.mode = Mode::Normal;
    head.initial_publish.complete = true;
    head
}

pub fn publish_shared_head(store: &TcpStore, head: &Head) -> Result<(), String> {
    store
        .publish(Condition::Create, head)
        .map(|_| ())
        .map_err(|error| format!("publish shared head: {error:?}"))
}

#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub expected: String,
    pub actual: String,
}

#[derive(Default)]
pub struct Checks {
    items: Vec<Check>,
}

impl Checks {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check(
        &mut self,
        name: &str,
        ok: bool,
        expected: impl Into<String>,
        actual: impl Into<String>,
    ) {
        self.items.push(Check {
            name: name.to_owned(),
            ok,
            expected: expected.into(),
            actual: actual.into(),
        });
    }

    pub fn eq_u64(&mut self, name: &str, expected: u64, actual: u64) {
        self.check(
            name,
            expected == actual,
            expected.to_string(),
            actual.to_string(),
        );
    }

    pub fn eq_usize(&mut self, name: &str, expected: usize, actual: usize) {
        self.check(
            name,
            expected == actual,
            expected.to_string(),
            actual.to_string(),
        );
    }

    pub fn eq_bool(&mut self, name: &str, expected: bool, actual: bool) {
        self.check(
            name,
            expected == actual,
            expected.to_string(),
            actual.to_string(),
        );
    }

    pub fn ge_u64(&mut self, name: &str, minimum: u64, actual: u64) {
        self.check(
            name,
            actual >= minimum,
            format!(">={minimum}"),
            actual.to_string(),
        );
    }

    pub fn le_u64(&mut self, name: &str, maximum: u64, actual: u64) {
        self.check(
            name,
            actual <= maximum,
            format!("<={maximum}"),
            actual.to_string(),
        );
    }

    pub fn finish(self) -> Result<Vec<Check>, String> {
        let failed: Vec<String> = self
            .items
            .iter()
            .filter(|item| !item.ok)
            .map(|item| {
                format!(
                    "{}: expected {}, actual {}",
                    item.name, item.expected, item.actual
                )
            })
            .collect();
        if failed.is_empty() {
            Ok(self.items)
        } else {
            Err(format!("budget violation: {}", failed.join("; ")))
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CatalogSummary {
    pub songs: usize,
    pub audio_resources: usize,
    pub audio_resource_bytes: u64,
    pub unique_audio_digests: usize,
    pub resource_songs_total: usize,
    pub resource_songs_max: usize,
    pub resources_single_song: usize,
    pub head_version: Option<u64>,
    pub head_mode: Option<String>,
    pub initial_complete: Option<bool>,
}

pub struct ResourceRow {
    pub digest: Digest,
    pub byte_len: u64,
    pub songs: Vec<Uuid>,
}

pub struct CatalogData {
    pub summary: CatalogSummary,
    pub songs: BTreeMap<Uuid, Digest>,
    pub resources: Vec<ResourceRow>,
}

pub fn load_catalog_data(store: &TcpStore) -> Result<CatalogData, String> {
    let catalog = Catalog::load(store).map_err(|error| format!("catalog load: {error}"))?;
    let head = catalog.snapshot().head.clone();
    let mut summary = CatalogSummary {
        head_version: Some(head.version),
        head_mode: Some(format!("{:?}", head.mode)),
        initial_complete: Some(head.initial_publish.complete),
        ..CatalogSummary::default()
    };
    let mut songs = BTreeMap::new();
    let mut resources = Vec::new();
    let mut digests = BTreeSet::new();
    for record in catalog.records() {
        match record {
            Record::Song { song_id, audio, .. } => {
                songs.insert(*song_id, *audio);
                summary.songs = summary.songs.saturating_add(1);
            }
            Record::Resource { resource } if resource.kind == ResourceKind::Audio => {
                summary.audio_resources = summary.audio_resources.saturating_add(1);
                summary.audio_resource_bytes = summary
                    .audio_resource_bytes
                    .saturating_add(resource.byte_len);
                digests.insert(resource.digest);
                summary.resource_songs_total = summary
                    .resource_songs_total
                    .saturating_add(resource.songs.len());
                summary.resource_songs_max = summary.resource_songs_max.max(resource.songs.len());
                if resource.songs.len() == 1 {
                    summary.resources_single_song = summary.resources_single_song.saturating_add(1);
                }
                resources.push(ResourceRow {
                    digest: resource.digest,
                    byte_len: resource.byte_len,
                    songs: resource.songs.clone(),
                });
            }
            _ => (),
        }
    }
    summary.unique_audio_digests = digests.len();
    Ok(CatalogData {
        summary,
        songs,
        resources,
    })
}

#[derive(Clone, Debug)]
pub struct ExpectedMapping {
    pub local: Uuid,
    pub shared: Uuid,
    pub digest: Digest,
    pub byte_len: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MappingSummary {
    pub expected: usize,
    pub matched_local: usize,
    pub matched_shared: usize,
    pub confirmed: usize,
    pub audio_match: usize,
    pub unique_audio: usize,
    pub mismatches: Vec<String>,
}

pub fn verify_mappings(
    device: &Device,
    expected: &[ExpectedMapping],
) -> Result<MappingSummary, String> {
    let journal = device.active_journal()?;
    let map = journal
        .identities()
        .map_err(|error| format!("identity map: {error}"))?;
    let mut summary = MappingSummary {
        expected: expected.len(),
        ..MappingSummary::default()
    };
    for item in expected {
        match map.by_local(item.local) {
            Some(mapping) => {
                if mapping.shared == item.shared {
                    summary.matched_local = summary.matched_local.saturating_add(1);
                } else if summary.mismatches.len() < 16 {
                    summary.mismatches.push(format!(
                        "local {} mapped to {} instead of {}",
                        item.local, mapping.shared, item.shared
                    ));
                }
                if mapping.status == Status::Confirmed {
                    summary.confirmed = summary.confirmed.saturating_add(1);
                }
                if mapping.audio.digest == item.digest && mapping.audio.byte_len == item.byte_len {
                    summary.audio_match = summary.audio_match.saturating_add(1);
                }
                if matches!(
                    mapping.basis,
                    echo_core::domain::object_store::identity::Basis::UniqueAudio
                ) {
                    summary.unique_audio = summary.unique_audio.saturating_add(1);
                }
            }
            None => {
                if summary.mismatches.len() < 16 {
                    summary
                        .mismatches
                        .push(format!("local {} has no mapping", item.local));
                }
            }
        }
        match map.by_shared(item.shared) {
            Some(mapping) if mapping.local == item.local => {
                summary.matched_shared = summary.matched_shared.saturating_add(1);
            }
            Some(mapping) => {
                if summary.mismatches.len() < 16 {
                    summary.mismatches.push(format!(
                        "shared {} mapped to {} instead of {}",
                        item.shared, mapping.local, item.local
                    ));
                }
            }
            None => {
                if summary.mismatches.len() < 16 {
                    summary
                        .mismatches
                        .push(format!("shared {} has no reverse mapping", item.shared));
                }
            }
        }
    }
    Ok(summary)
}

#[derive(Clone, Debug, Serialize)]
pub struct CounterSelfCheck {
    pub ok: bool,
    pub mismatches: Vec<String>,
    pub expected: BTreeMap<String, u64>,
    pub actual: BTreeMap<String, u64>,
}

fn stats_map(stats: &Stats) -> BTreeMap<String, u64> {
    let mut map = BTreeMap::new();
    let mut insert = |name: &str, value: u64| {
        map.insert(name.to_owned(), value);
    };
    insert("total_requests", stats.total_requests);
    insert("head_gets", stats.head_gets);
    insert("conditional_head_gets", stats.conditional_head_gets);
    insert("head_unchanged", stats.head_unchanged);
    insert("root_writes", stats.root_writes);
    insert("root_write_bytes", stats.root_write_bytes);
    insert("page_gets", stats.page_gets);
    insert("page_get_bytes", stats.page_get_bytes);
    insert("page_get_hashed_bytes", stats.page_get_hashed_bytes);
    insert("page_puts", stats.page_puts);
    insert("page_put_bytes", stats.page_put_bytes);
    insert("page_put_hashed_bytes", stats.page_put_hashed_bytes);
    insert("content_opens", stats.content_opens);
    insert("content_open_missing", stats.content_open_missing);
    insert("content_open_bytes", stats.content_open_bytes);
    insert("content_open_hashed_bytes", stats.content_open_hashed_bytes);
    insert("content_creates", stats.content_creates);
    insert("content_upload_bytes", stats.content_upload_bytes);
    insert(
        "content_create_hashed_bytes",
        stats.content_create_hashed_bytes,
    );
    insert("claim_reads", stats.claim_reads);
    insert("claim_creates", stats.claim_creates);
    insert("claim_replaces", stats.claim_replaces);
    insert("claim_deletes", stats.claim_deletes);
    insert("original_heads", stats.original_heads);
    insert("claim_bytes_read", stats.claim_bytes_read);
    insert("claim_bytes_written", stats.claim_bytes_written);
    insert("upload_buffer_peak_bytes", stats.upload_buffer_peak_bytes);
    insert("server_staging_writes", stats.server_staging_writes);
    insert("server_disk_write_bytes", stats.server_disk_write_bytes);
    insert("object_lists", stats.object_lists);
    insert("object_heads", stats.object_heads);
    insert("object_reads", stats.object_reads);
    insert("object_deletes", stats.object_deletes);
    insert("object_delete_bytes", stats.object_delete_bytes);
    insert("multipart_lists", stats.multipart_lists);
    insert("version_lists", stats.version_lists);
    map
}

/// Run a known sequence of positive operations and verify the server and client
/// counters move by the exact expected amounts. Used after scenario metrics are
/// captured so the probe never contaminates scenario totals.
#[allow(clippy::too_many_lines)] // Complete positive counter probe with exact expected deltas.
pub fn counter_self_check(store: &TcpStore) -> Result<CounterSelfCheck, String> {
    store
        .reset()
        .map_err(|error| format!("self-check reset: {error:?}"))?;
    let snapshot = store
        .head(None)
        .map_err(|error| format!("self-check head: {error:?}"))?
        .ok_or_else(|| "counter self-check requires an existing head".to_owned())?;
    let unchanged = store
        .head(Some(&snapshot.token))
        .map_err(|error| format!("self-check conditional head: {error:?}"))?;
    let page_bytes = format!("budget-counter-page-{}", Uuid::new_v4()).into_bytes();
    let page_ref = PageRef::new(Uuid::new_v4(), Uuid::new_v4(), &page_bytes);
    store
        .create_page(&page_ref, &page_bytes)
        .map_err(|error| format!("self-check create page: {error:?}"))?;
    let read_page = store
        .page(&page_ref)
        .map_err(|error| format!("self-check page: {error:?}"))?;
    let content_bytes = format!("budget-counter-content-{}", Uuid::new_v4()).into_bytes();
    let resource = Resource {
        digest: Digest::of(&content_bytes),
        byte_len: u64::try_from(content_bytes.len()).map_err(|error| error.to_string())?,
        resource_space_id: Uuid::new_v4(),
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![Uuid::new_v4()],
    };
    store
        .create(&resource, &mut Cursor::new(&content_bytes))
        .map_err(|error| format!("self-check content create: {error:?}"))?;
    let mut stream = store
        .open(&resource, Start::Beginning)
        .map_err(|error| format!("self-check content open: {error:?}"))?;
    let mut opened = Vec::new();
    stream
        .reader
        .read_to_end(&mut opened)
        .map_err(|error| format!("self-check content read: {error}"))?;
    let missing = Resource {
        digest: Digest::of(b"budget-counter-missing"),
        byte_len: 23,
        resource_space_id: Uuid::new_v4(),
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![Uuid::new_v4()],
    };
    let missing_result = store.open(&missing, Start::Beginning);
    let shared = Uuid::new_v4();
    let space = Uuid::new_v4();
    let claim_bytes = format!("budget-counter-claim-{}", Uuid::new_v4()).into_bytes();
    let claim_digest = Digest::of(&claim_bytes);
    let claim = new_claim(
        shared,
        space,
        claim_digest,
        u64::try_from(claim_bytes.len()).map_err(|error| error.to_string())?,
        Uuid::new_v4(),
        Uuid::new_v4(),
        90,
    )
    .map_err(|error| format!("self-check new claim: {error}"))?;
    let absent = store
        .read_claim(space, claim_digest)
        .map_err(|error| format!("self-check claim read absent: {error:?}"))?;
    let claim_token = store
        .create_claim(space, claim_digest, &claim)
        .map_err(|error| format!("self-check claim create: {error:?}"))?;
    let observed = store
        .read_claim(space, claim_digest)
        .map_err(|error| format!("self-check claim read observed: {error:?}"))?;
    let abandoned =
        abandon_claim(&claim).map_err(|error| format!("self-check abandon: {error}"))?;
    let claim_token2 = store
        .replace_claim(space, claim_digest, &claim_token, &abandoned)
        .map_err(|error| format!("self-check claim replace: {error:?}"))?;
    let original_head = store
        .head_original(&resource)
        .map_err(|error| format!("self-check original head: {error:?}"))?;
    store
        .delete_claim(space, claim_digest, &claim_token2)
        .map_err(|error| format!("self-check claim delete: {error:?}"))?;
    let client = store.stats();
    let server = store
        .server_stats()
        .map_err(|error| format!("self-check server stats: {error:?}"))?;

    let page_len = u64::try_from(page_bytes.len()).map_err(|error| error.to_string())?;
    let content_len = u64::try_from(content_bytes.len()).map_err(|error| error.to_string())?;
    let claim_len = u64::try_from(claim.encode().map_or(0, |bytes| bytes.len())).unwrap_or(0);
    let abandoned_len =
        u64::try_from(abandoned.encode().map_or(0, |bytes| bytes.len())).unwrap_or(0);
    let mut expected_server = BTreeMap::new();
    let mut expect = |name: &str, value: u64| {
        expected_server.insert(name.to_owned(), value);
    };
    expect("total_requests", 13);
    expect("head_gets", 2);
    expect("conditional_head_gets", 1);
    expect("head_unchanged", 1);
    expect("root_writes", 0);
    expect("page_puts", 1);
    expect("page_put_bytes", page_len);
    expect("page_put_hashed_bytes", page_len);
    expect("page_gets", 1);
    expect("page_get_bytes", page_len);
    expect("content_creates", 1);
    expect("content_opens", 2);
    expect("content_open_missing", 1);
    expect("content_upload_bytes", content_len);
    expect("content_create_hashed_bytes", content_len);
    expect("content_open_bytes", content_len);
    expect("claim_reads", 2);
    expect("claim_creates", 1);
    expect("claim_replaces", 1);
    expect("claim_deletes", 1);
    expect("original_heads", 1);
    expect("claim_bytes_read", claim_len);
    expect(
        "claim_bytes_written",
        claim_len.saturating_add(abandoned_len),
    );

    let mut expected_client = expected_server.clone();
    expected_client.insert("page_get_hashed_bytes".into(), page_len);
    expected_client.insert("content_open_hashed_bytes".into(), content_len);
    expected_client.insert("upload_buffer_peak_bytes".into(), content_len);
    expected_client.insert("server_staging_writes".into(), 0);
    expected_client.insert("server_disk_write_bytes".into(), 0);

    let actual_server = stats_map(&server.stats);
    let actual_client = stats_map(&client);
    let mut mismatches = Vec::new();
    for (name, expected) in &expected_server {
        let actual = actual_server.get(name).copied().unwrap_or(0);
        if actual != *expected {
            mismatches.push(format!(
                "server {name}: expected {expected}, actual {actual}"
            ));
        }
    }
    for (name, expected) in &expected_client {
        let actual = actual_client.get(name).copied().unwrap_or(0);
        if actual != *expected {
            mismatches.push(format!(
                "client {name}: expected {expected}, actual {actual}"
            ));
        }
    }
    if absent.is_some() {
        mismatches.push("server claim read before create returned Some".into());
    }
    if observed.is_none() {
        mismatches.push("server claim read after create returned None".into());
    }
    if unchanged.is_some() {
        mismatches.push("conditional head returned a changed snapshot".into());
    }
    if read_page != page_bytes {
        mismatches.push("self-check page bytes changed".into());
    }
    if opened != content_bytes {
        mismatches.push("self-check content bytes changed".into());
    }
    if !matches!(
        missing_result,
        Err(echo_core::application::ports::object_store::StoreError::Missing)
    ) {
        mismatches.push("missing content open did not return Missing".into());
    }
    if original_head.is_none() {
        mismatches.push("head_original did not find the uploaded content".to_owned());
    }
    Ok(CounterSelfCheck {
        ok: mismatches.is_empty(),
        mismatches,
        expected: {
            let mut merged = expected_server;
            for (name, value) in expected_client {
                merged.entry(name).or_insert(value);
            }
            merged
        },
        actual: actual_server,
    })
}

pub fn ensure_self_check(store: &TcpStore) -> Result<CounterSelfCheck, String> {
    let result = counter_self_check(store)?;
    if result.ok {
        Ok(result)
    } else {
        Err(format!(
            "counter self-check failed: {}",
            result.mismatches.join("; ")
        ))
    }
}

#[derive(Serialize)]
pub struct ScenarioReport {
    pub scenario: String,
    pub run_index: usize,
    pub started_unix: u64,
    pub wall_ms: u64,
    pub songs: usize,
    pub audio_bytes_each: usize,
    pub batch_size: usize,
    pub client_stats: Stats,
    pub server_stats: Stats,
    pub server_window_rusage: Rusage,
    pub server_process_rusage: Rusage,
    pub client_rusage: Rusage,
    pub client_process_rusage: Rusage,
    pub file_stats: FileStats,
    pub control_stats: ControlStats,
    pub object_counts: ObjectCounts,
    pub fixture: FixtureMetrics,
    pub catalog: CatalogSummary,
    pub checks: Vec<Check>,
    pub details: serde_json::Value,
    pub counter_self_check: CounterSelfCheck,
    pub server_backend: String,
    pub notes: Vec<String>,
}

pub fn run_index() -> usize {
    std::env::var("ECHO_BUDGET_RUN_INDEX")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

pub fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

pub fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

pub fn connect_store() -> Result<Arc<TcpStore>, String> {
    let path = std::env::var("ECHO_BUDGET_PORT_FILE")
        .map_err(|_| "missing ECHO_BUDGET_PORT_FILE".to_owned())?;
    let text = fs::read_to_string(&path).map_err(|error| format!("read port file: {error}"))?;
    let port = text
        .trim()
        .parse::<u16>()
        .map_err(|error| format!("parse port: {error}"))?;
    TcpStore::connect(port).map(Arc::new)
}

pub fn add_stats(a: &Stats, b: &Stats) -> Stats {
    let mut out = a.clone();
    out.total_requests = out.total_requests.saturating_add(b.total_requests);
    out.head_gets = out.head_gets.saturating_add(b.head_gets);
    out.conditional_head_gets = out
        .conditional_head_gets
        .saturating_add(b.conditional_head_gets);
    out.head_missing = out.head_missing.saturating_add(b.head_missing);
    out.head_unchanged = out.head_unchanged.saturating_add(b.head_unchanged);
    out.root_writes = out.root_writes.saturating_add(b.root_writes);
    out.root_writes_ok = out.root_writes_ok.saturating_add(b.root_writes_ok);
    out.root_writes_changed = out
        .root_writes_changed
        .saturating_add(b.root_writes_changed);
    out.root_write_bytes = out.root_write_bytes.saturating_add(b.root_write_bytes);
    out.root_write_hashed_bytes = out
        .root_write_hashed_bytes
        .saturating_add(b.root_write_hashed_bytes);
    out.page_gets = out.page_gets.saturating_add(b.page_gets);
    out.page_get_bytes = out.page_get_bytes.saturating_add(b.page_get_bytes);
    out.page_get_hashed_bytes = out
        .page_get_hashed_bytes
        .saturating_add(b.page_get_hashed_bytes);
    out.page_puts = out.page_puts.saturating_add(b.page_puts);
    out.page_put_bytes = out.page_put_bytes.saturating_add(b.page_put_bytes);
    out.page_put_hashed_bytes = out
        .page_put_hashed_bytes
        .saturating_add(b.page_put_hashed_bytes);
    out.content_opens = out.content_opens.saturating_add(b.content_opens);
    out.content_open_missing = out
        .content_open_missing
        .saturating_add(b.content_open_missing);
    out.content_open_bytes = out.content_open_bytes.saturating_add(b.content_open_bytes);
    out.content_open_hashed_bytes = out
        .content_open_hashed_bytes
        .saturating_add(b.content_open_hashed_bytes);
    out.content_creates = out.content_creates.saturating_add(b.content_creates);
    out.content_create_changed = out
        .content_create_changed
        .saturating_add(b.content_create_changed);
    out.content_upload_bytes = out
        .content_upload_bytes
        .saturating_add(b.content_upload_bytes);
    out.content_create_hashed_bytes = out
        .content_create_hashed_bytes
        .saturating_add(b.content_create_hashed_bytes);
    out.claim_reads = out.claim_reads.saturating_add(b.claim_reads);
    out.claim_creates = out.claim_creates.saturating_add(b.claim_creates);
    out.claim_replaces = out.claim_replaces.saturating_add(b.claim_replaces);
    out.claim_deletes = out.claim_deletes.saturating_add(b.claim_deletes);
    out.original_heads = out.original_heads.saturating_add(b.original_heads);
    out.claim_bytes_read = out.claim_bytes_read.saturating_add(b.claim_bytes_read);
    out.claim_bytes_written = out
        .claim_bytes_written
        .saturating_add(b.claim_bytes_written);
    out.claim_hashed_bytes = out.claim_hashed_bytes.saturating_add(b.claim_hashed_bytes);
    out.server_staging_writes = out
        .server_staging_writes
        .saturating_add(b.server_staging_writes);
    out.server_staging_bytes = out
        .server_staging_bytes
        .saturating_add(b.server_staging_bytes);
    out.server_staging_peak_bytes = out
        .server_staging_peak_bytes
        .max(b.server_staging_peak_bytes);
    out.server_disk_read_bytes = out
        .server_disk_read_bytes
        .saturating_add(b.server_disk_read_bytes);
    out.server_disk_write_bytes = out
        .server_disk_write_bytes
        .saturating_add(b.server_disk_write_bytes);
    out.upload_buffer_peak_bytes = out.upload_buffer_peak_bytes.max(b.upload_buffer_peak_bytes);
    out.object_lists = out.object_lists.saturating_add(b.object_lists);
    out.object_heads = out.object_heads.saturating_add(b.object_heads);
    out.object_reads = out.object_reads.saturating_add(b.object_reads);
    out.object_deletes = out.object_deletes.saturating_add(b.object_deletes);
    out.object_delete_bytes = out
        .object_delete_bytes
        .saturating_add(b.object_delete_bytes);
    out.multipart_lists = out.multipart_lists.saturating_add(b.multipart_lists);
    out.version_lists = out.version_lists.saturating_add(b.version_lists);
    out
}

pub fn add_file_stats(a: &FileStats, b: &FileStats) -> FileStats {
    FileStats {
        original_opens: a.original_opens.saturating_add(b.original_opens),
        original_read_bytes: a.original_read_bytes.saturating_add(b.original_read_bytes),
        download_stage_writes: a
            .download_stage_writes
            .saturating_add(b.download_stage_writes),
        download_stage_bytes: a
            .download_stage_bytes
            .saturating_add(b.download_stage_bytes),
        download_stage_peak_bytes: a.download_stage_peak_bytes.max(b.download_stage_peak_bytes),
        download_stage_active_bytes: a
            .download_stage_active_bytes
            .saturating_add(b.download_stage_active_bytes),
        download_restore_hashed_bytes: a
            .download_restore_hashed_bytes
            .saturating_add(b.download_restore_hashed_bytes),
        download_verify_bytes: a
            .download_verify_bytes
            .saturating_add(b.download_verify_bytes),
        download_verify_hashed_bytes: a
            .download_verify_hashed_bytes
            .saturating_add(b.download_verify_hashed_bytes),
        download_publish_count: a
            .download_publish_count
            .saturating_add(b.download_publish_count),
        download_publish_bytes: a
            .download_publish_bytes
            .saturating_add(b.download_publish_bytes),
    }
}

pub const fn add_control_stats(a: &ControlStats, b: &ControlStats) -> ControlStats {
    ControlStats {
        commits: a.commits.saturating_add(b.commits),
        recoveries: a.recoveries.saturating_add(b.recoveries),
        replay_calls: a.replay_calls.saturating_add(b.replay_calls),
        replay_records: a.replay_records.saturating_add(b.replay_records),
        begin_writes: a.begin_writes.saturating_add(b.begin_writes),
    }
}

pub fn combine_fixture(a: &FixtureMetrics, b: &FixtureMetrics) -> FixtureMetrics {
    FixtureMetrics {
        songs: a.songs.saturating_add(b.songs),
        audio_bytes_each: a.audio_bytes_each.max(b.audio_bytes_each),
        audio_bytes_total: a.audio_bytes_total.saturating_add(b.audio_bytes_total),
        files_written: a.files_written.saturating_add(b.files_written),
        file_bytes_written: a.file_bytes_written.saturating_add(b.file_bytes_written),
        files_read_back: a.files_read_back.saturating_add(b.files_read_back),
        hash_bytes: a.hash_bytes.saturating_add(b.hash_bytes),
        evidence_wall_ms: a.evidence_wall_ms.max(b.evidence_wall_ms),
        local_manifest_batches: a
            .local_manifest_batches
            .saturating_add(b.local_manifest_batches),
    }
}

pub fn client_and_server_total_checks(checks: &mut Checks, client: &Stats, server: &Stats) {
    checks.eq_u64(
        "requests.client_equals_server",
        server.total_requests,
        client.total_requests,
    );
}

pub fn write_report<T: Serialize>(value: &T) -> Result<(), String> {
    let path = std::env::var("ECHO_BUDGET_CLIENT_OUT")
        .map_err(|_| "missing ECHO_BUDGET_CLIENT_OUT".to_owned())?;
    let json = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    if let Some(parent) = std::path::Path::new(&path).parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    fs::write(&path, json).map_err(|error| error.to_string())?;
    println!("ECHO_BUDGET_CLIENT {path}");
    Ok(())
}

pub fn capture_server(store: &TcpStore) -> Result<ServerStatsResponse, String> {
    store
        .server_stats()
        .map_err(|error| format!("server stats: {error:?}"))
}

pub fn idle_sleep(duration: Duration) -> Duration {
    let started = Instant::now();
    std::thread::sleep(duration);
    started.elapsed()
}
