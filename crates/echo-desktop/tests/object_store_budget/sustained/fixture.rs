//! Shared five-song fixture and metrics helpers for the sustained workload.
//!
//! Two devices are prepared through the real first-publication and join paths
//! so both sides have confirmed identity mappings and their own local song
//! UUIDs. Every playback, publish and maintenance operation in this module
//! family runs through real Core APIs over the loopback counting store.

use super::client::TcpStore;
use super::metrics::*;
use super::scenarios::*;
use echo_core::application::object_store::claims::{ClaimPolicy, UploadClaims};
use echo_core::application::object_store::incremental::{
    Error as IncrementalError, Import, ImportItem, ImportStatus, Incremental, OriginalStatus,
};
use echo_core::application::object_store::join::{Initial, Join, JoinOptions};
use echo_core::application::object_store::publication::{Goal, Progress, PublishError, Publisher};
use echo_core::application::object_store::Catalog;
use echo_core::application::ports::object_store::{StoreError, VersionStore};
use echo_core::domain::library::DeviceId;
use echo_core::domain::object_store::writer::Installation;
use echo_core::domain::object_store::{Digest, Document, Kind, Mode, Record, ResourceKind};
use echo_core::infrastructure::core::WallClock;
use serde::Serialize;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::time::Duration;
use uuid::Uuid;

pub const SONG_COUNT: usize = 5;
pub const PLAYS_PER_SIDE: usize = 1_000;
pub const BATCH_THRESHOLD: u32 = 32;
pub const BATCH_INTERVAL_MS: u64 = 500;

#[derive(Clone, Debug)]
pub struct SongSpec {
    pub shared: Uuid,
    pub local_a: Uuid,
    pub local_b: Uuid,
    pub digest: Digest,
    pub byte_len: u64,
}

pub struct Fixture {
    pub a: Device,
    pub b: Device,
    pub songs: Vec<SongSpec>,
    pub audio_bytes: usize,
    pub metrics: FixtureMetrics,
    pub mappings: MappingSummary,
}

impl Fixture {
    pub fn audio(&self, index: usize) -> Vec<u8> {
        audio_for(index, self.audio_bytes)
    }

    pub fn a_local(&self, index: usize) -> Uuid {
        self.songs[index].local_a
    }

    pub fn b_local(&self, index: usize) -> Uuid {
        self.songs[index].local_b
    }

    pub fn shared(&self, index: usize) -> Uuid {
        self.songs[index].shared
    }

    pub fn slot(&self, index: usize) -> u8 {
        Digest::of(self.shared(index).as_bytes()).slot()
    }

    pub fn reset_measured_stats(&self) {
        self.a.files.reset_stats();
        self.a.control.reset_stats();
        self.b.files.reset_stats();
        self.b.control.reset_stats();
    }
}

fn find_id(base: u128, target_slot: u8, same_slot: bool) -> Uuid {
    for offset in 0..200_000u128 {
        let id = Uuid::from_u128(base + offset);
        if (Digest::of(id.as_bytes()).slot() == target_slot) == same_slot {
            return id;
        }
    }
    Uuid::from_u128(base)
}

pub fn fixture_songs(audio_bytes: usize) -> Vec<SongSpec> {
    let shared0 = Uuid::from_u128(0x5_0000);
    let slot0 = Digest::of(shared0.as_bytes()).slot();
    let shared1 = find_id(0x5_1000, slot0, true);
    let shared2 = find_id(0x5_2000, slot0, false);
    let shared = [
        shared0,
        shared1,
        shared2,
        Uuid::from_u128(0x5_3000),
        Uuid::from_u128(0x5_4000),
    ];
    (0..SONG_COUNT)
        .map(|index| {
            let bytes = audio_for(index, audio_bytes);
            SongSpec {
                shared: shared[index],
                local_a: shared[index],
                local_b: Uuid::from_u128(0x6_0000 + (index as u128) * 0x100),
                digest: Digest::of(&bytes),
                byte_len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            }
        })
        .collect()
}

fn initial<'a>(device: &'a Device, store: &'a TcpStore, batch_size: usize) -> Initial<'a> {
    Initial {
        control: &device.control,
        projection: &device.projection,
        store,
        content: store,
        originals: device.files.as_ref(),
        root: device.root,
        installation: device.installation,
        writer_id: device.writer_id,
        batch_size,
    }
}

fn publish_initial(
    device: &Device,
    store: &TcpStore,
    evidence: &echo_core::application::object_store::identity::Evidence,
) -> Result<(), String> {
    let batch_size = SONG_COUNT;
    let started = initial(device, store, batch_size)
        .start(evidence)
        .map_err(|error| format!("initial start: {error}"))?;
    if started.pending_songs != SONG_COUNT {
        return Err(format!(
            "initial started with {} pending songs",
            started.pending_songs
        ));
    }
    for _ in 0..SONG_COUNT + 4 {
        let outcome = initial(device, store, batch_size)
            .publish_batch(evidence)
            .map_err(|error| format!("initial publish_batch: {error}"))?;
        if !outcome.published {
            break;
        }
    }
    let finished = initial(device, store, batch_size)
        .finish(evidence)
        .map_err(|error| format!("initial finish: {error}"))?;
    if !finished.complete || finished.mode != Mode::Normal {
        return Err(format!(
            "initial did not finish normally: complete={}, mode={:?}",
            finished.complete, finished.mode
        ));
    }
    Ok(())
}

fn join(
    device: &Device,
    store: &TcpStore,
    evidence: &echo_core::application::object_store::identity::Evidence,
) -> Result<echo_core::application::object_store::join::JoinOutcome, String> {
    let join = Join {
        control: &device.control,
        projection: &device.projection,
        libraries: &device.libraries,
        files: device.files.as_ref(),
        version: store,
        content: store,
        originals: device.files.as_ref(),
        root: device.root,
        installation: device.installation,
        writer_id: device.writer_id,
        device: DeviceId::from_uuid(device.writer_id),
    };
    let options = JoinOptions::default();
    let preview = join
        .preview(evidence, &options)
        .map_err(|error| format!("join preview: {error}"))?;
    join.confirm(&preview, evidence, &options)
        .map_err(|error| format!("join confirm: {error}"))
}

fn establish_creator(
    device: &Device,
    store: &TcpStore,
    evidence: &echo_core::application::object_store::identity::Evidence,
    songs: &[SongSpec],
) -> Result<(), String> {
    let journal = device.active_journal()?;
    let clock = WallClock::new();
    let upload = UploadClaims::new(store, store, &clock, journal.scope.shared, device.writer_id)
        .with_policy(ClaimPolicy::default());
    let publisher = Publisher {
        store,
        writer_id: device.writer_id,
        installation: device.installation,
    };
    let items: Vec<ImportItem> = songs
        .iter()
        .map(|song| ImportItem {
            local: song.local_a,
            mime: "audio/flac".into(),
        })
        .collect();
    let import = Import {
        journal,
        store,
        claims: store,
        upload: &upload,
        publisher: &publisher,
        writer_may_delete_claims: false,
    };
    let outcome = import
        .publish(evidence, &items, DeviceId::from_uuid(device.writer_id))
        .map_err(|error| format!("creator import publish: {error}"))?;
    if outcome.status != ImportStatus::Published || !outcome.review.is_empty() {
        return Err(format!(
            "creator import did not publish cleanly: status={:?}, review={:?}",
            outcome.status, outcome.review
        ));
    }
    if outcome.mappings.len() != songs.len() {
        return Err(format!(
            "creator import established {} of {} mappings",
            outcome.mappings.len(),
            songs.len()
        ));
    }
    let expected: Vec<ExpectedMapping> = songs
        .iter()
        .map(|song| ExpectedMapping {
            local: song.local_a,
            shared: song.shared,
            digest: song.digest,
            byte_len: song.byte_len,
        })
        .collect();
    let mappings = verify_mappings(device, &expected)?;
    if !mappings.mismatches.is_empty() {
        return Err(format!("creator mappings mismatch: {mappings:?}"));
    }
    let journal = device.active_journal()?;
    let mut pass = Incremental::open(&journal, store)
        .map_err(|error| format!("creator baseline open: {error}"))?;
    if pass.remaining() != 0 || pass.has_pending() {
        return Err(format!(
            "creator baseline has work: remaining={}, pending={}",
            pass.remaining(),
            pass.has_pending()
        ));
    }
    let finished = pass
        .finish(&journal, store, true)
        .map_err(|error| format!("creator baseline finish: {error}"))?;
    if !finished && pass.state().frontier.complete != Some(pass.catalog().snapshot().head.version) {
        return Err("creator baseline did not confirm completion".to_owned());
    }
    Ok(())
}

fn establish_baseline(device: &Device, store: &TcpStore) -> Result<(), String> {
    let mut trace = RetryTrace::default();
    let _ = settle_device(device, store, &mut trace)?;
    let journal = device.active_journal()?;
    let mut pass =
        Incremental::open(&journal, store).map_err(|error| format!("baseline open: {error}"))?;
    if pass.has_pending() || pass.remaining() != 0 {
        return Err(format!(
            "baseline has work: pending={}, remaining={}",
            pass.has_pending(),
            pass.remaining()
        ));
    }
    let finished = pass
        .finish(&journal, store, true)
        .map_err(|error| format!("baseline finish: {error}"))?;
    if !finished && pass.state().frontier.complete != Some(pass.catalog().snapshot().head.version) {
        return Err("baseline did not confirm completion".to_owned());
    }
    Ok(())
}

pub fn build_fixture(
    store: &TcpStore,
    tag_base: u128,
    audio_bytes: usize,
) -> Result<Fixture, String> {
    let songs = fixture_songs(audio_bytes);
    let a = Device::new(tag_base, tag_base + 0x200)?;
    let b = Device::new(tag_base + 0x100, tag_base + 0x201)?;
    let a_seed: Vec<_> = songs
        .iter()
        .enumerate()
        .map(|(index, song)| {
            (
                song.local_a,
                format!("media/a-{index}.flac"),
                audio_for(index, audio_bytes),
            )
        })
        .collect();
    let seeded_a = seed_local(&a, &a_seed)?;
    publish_initial(&a, store, &seeded_a.evidence)?;
    establish_creator(&a, store, &seeded_a.evidence, &songs)?;
    let b_seed: Vec<_> = songs
        .iter()
        .enumerate()
        .map(|(index, song)| {
            (
                song.local_b,
                format!("media/b-{index}.flac"),
                audio_for(index, audio_bytes),
            )
        })
        .collect();
    let seeded_b = seed_local(&b, &b_seed)?;
    let outcome = join(&b, store, &seeded_b.evidence)?;
    establish_baseline(&b, store)?;
    let expected: Vec<ExpectedMapping> = songs
        .iter()
        .map(|song| ExpectedMapping {
            local: song.local_b,
            shared: song.shared,
            digest: song.digest,
            byte_len: song.byte_len,
        })
        .collect();
    let mappings = verify_mappings(&b, &expected)?;
    if !outcome.complete || !mappings.mismatches.is_empty() {
        return Err(format!(
            "join fixture incomplete: complete={}, mappings={:?}",
            outcome.complete, mappings
        ));
    }
    Ok(Fixture {
        a,
        b,
        songs,
        audio_bytes,
        metrics: seeded_a.fixture,
        mappings,
    })
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RetryTrace {
    pub events: u64,
    pub retry_requests: u64,
    pub retry_read_bytes: u64,
    pub retry_write_bytes: u64,
    pub retry_page_reads: BTreeMap<String, u64>,
    pub retry_page_writes: BTreeMap<String, u64>,
    pub lost_response_recoveries: u64,
    pub conflict_recoveries: u64,
}

impl RetryTrace {
    pub fn add(&mut self, other: &Self) {
        self.events = self.events.saturating_add(other.events);
        self.retry_requests = self.retry_requests.saturating_add(other.retry_requests);
        self.retry_read_bytes = self.retry_read_bytes.saturating_add(other.retry_read_bytes);
        self.retry_write_bytes = self
            .retry_write_bytes
            .saturating_add(other.retry_write_bytes);
        self.lost_response_recoveries = self
            .lost_response_recoveries
            .saturating_add(other.lost_response_recoveries);
        self.conflict_recoveries = self
            .conflict_recoveries
            .saturating_add(other.conflict_recoveries);
        for (key, value) in &other.retry_page_reads {
            *self.retry_page_reads.entry(key.clone()).or_default() += value;
        }
        for (key, value) in &other.retry_page_writes {
            *self.retry_page_writes.entry(key.clone()).or_default() += value;
        }
    }
}

pub const fn read_bytes(stats: &Stats) -> u64 {
    stats
        .page_get_bytes
        .saturating_add(stats.content_open_bytes)
        .saturating_add(stats.claim_bytes_read)
}

pub const fn write_bytes(stats: &Stats) -> u64 {
    stats
        .root_write_bytes
        .saturating_add(stats.page_put_bytes)
        .saturating_add(stats.content_upload_bytes)
        .saturating_add(stats.claim_bytes_written)
}

fn slot_delta(
    before: &BTreeMap<(String, u8), u64>,
    after: &BTreeMap<(String, u8), u64>,
) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for (key, value) in after {
        let prior = before.get(key).copied().unwrap_or(0);
        if value > &prior {
            out.insert(format!("{}:{}", key.0, key.1), value - prior);
        }
    }
    out
}

const fn is_changed(error: &IncrementalError) -> bool {
    matches!(
        error,
        IncrementalError::Store(StoreError::Changed)
            | IncrementalError::Publish(PublishError::Store(StoreError::Changed))
    )
}

const fn is_uncertain(error: &IncrementalError) -> bool {
    matches!(
        error,
        IncrementalError::Publish(PublishError::Store(
            StoreError::Unavailable | StoreError::Unknown
        )) | IncrementalError::Store(StoreError::Unavailable | StoreError::Unknown)
    )
}

fn measure_retry(
    store: &TcpStore,
    before_stats: &Stats,
    before_reads: &BTreeMap<(String, u8), u64>,
    before_writes: &BTreeMap<(String, u8), u64>,
    trace: &mut RetryTrace,
) {
    let after_stats = store.stats();
    trace.events = trace.events.saturating_add(1);
    trace.retry_requests = trace.retry_requests.saturating_add(
        after_stats
            .total_requests
            .saturating_sub(before_stats.total_requests),
    );
    trace.retry_read_bytes = trace
        .retry_read_bytes
        .saturating_add(read_bytes(&after_stats).saturating_sub(read_bytes(before_stats)));
    trace.retry_write_bytes = trace
        .retry_write_bytes
        .saturating_add(write_bytes(&after_stats).saturating_sub(write_bytes(before_stats)));
    for (key, value) in slot_delta(before_reads, &store.page_read_slots()) {
        *trace.retry_page_reads.entry(key).or_default() += value;
    }
    for (key, value) in slot_delta(before_writes, &store.page_write_slots()) {
        *trace.retry_page_writes.entry(key).or_default() += value;
    }
}

fn drain_incoming(
    mut pass: Incremental,
    journal: &echo_core::application::object_store::recovery::Journal<'_>,
    device_id: DeviceId,
) -> Result<Incremental, String> {
    loop {
        let Some(incoming) = pass
            .incoming()
            .map_err(|error| format!("incoming: {error}"))?
        else {
            return Ok(pass);
        };
        let batch = Incremental::restore_batch_with(
            journal,
            &incoming,
            device_id,
            pass.identities(),
            pass.state(),
            pass.catalog(),
        )
        .map_err(|error| format!("restore incoming: {error}"))?
        .ok_or_else(|| "incoming range could not be restored locally".to_owned())?;
        let applied = pass
            .apply_next(journal, |_, _| Ok(Some(batch.clone())))
            .map_err(|error| format!("apply incoming: {error}"))?;
        if !applied {
            return Err("incoming range did not apply".to_owned());
        }
    }
}

/// Refresh local candidates, admit durable edits, publish ready operations and
/// recover an uncertain or contended root without dropping local work.
pub fn flush_pass(
    pass: Incremental,
    journal: &echo_core::application::object_store::recovery::Journal<'_>,
    store: &TcpStore,
    installation: Installation,
    writer_id: Uuid,
    device_id: DeviceId,
    trace: &mut RetryTrace,
) -> Result<Incremental, String> {
    const MAX_PUBLISH_ATTEMPTS: usize = 512;
    let mut pass = pass
        .refresh(journal, store)
        .map_err(|error| format!("incremental refresh: {error}"))?;
    pass.admit_edits(journal, device_id)
        .map_err(|error| format!("admit_edits: {error}"))?;
    pass = drain_incoming(pass, journal, device_id)?;
    let publisher = Publisher {
        store,
        writer_id,
        installation,
    };
    for _ in 0..MAX_PUBLISH_ATTEMPTS {
        if pass.state().writer.pending().is_empty() && pass.state().writer.frozen().is_none() {
            return Ok(pass);
        }
        match pass.publish_ready(journal, &publisher, |_| Ok(OriginalStatus::Offline)) {
            Ok(pass) => return Ok(pass),
            Err(error) if is_changed(&error) || is_uncertain(&error) => {
                let uncertain = is_uncertain(&error);
                let before_stats = store.stats();
                let before_reads = store.page_read_slots();
                let before_writes = store.page_write_slots();
                if uncertain {
                    let _ = store.reconnect();
                }
                let mut reopened = Incremental::open(journal, store)
                    .map_err(|error| format!("reopen after retryable publish: {error}"))?;
                if reopened.state().writer.frozen().is_some() {
                    let mut applied = false;
                    for _ in 0..MAX_PUBLISH_ATTEMPTS {
                        let (next, progress) = reopened
                            .resume(journal, &publisher, Goal::Apply, |_| {
                                std::thread::yield_now();
                                Ok(())
                            })
                            .map_err(|error| format!("resume frozen publish: {error}"))?;
                        reopened = next;
                        match progress {
                            Progress::Confirmed(receipt)
                                if receipt.result
                                    == echo_core::domain::object_store::Outcome::Applied =>
                            {
                                applied = true;
                                break;
                            }
                            Progress::Contended => (),
                            other => {
                                return Err(format!("frozen resume did not apply: {other:?}"));
                            }
                        }
                    }
                    if !applied {
                        return Err("frozen resume remained contended".to_owned());
                    }
                }
                reopened = drain_incoming(reopened, journal, device_id)?;
                if uncertain {
                    trace.lost_response_recoveries =
                        trace.lost_response_recoveries.saturating_add(1);
                } else {
                    trace.conflict_recoveries = trace.conflict_recoveries.saturating_add(1);
                }
                measure_retry(store, &before_stats, &before_reads, &before_writes, trace);
                pass = reopened;
            }
            Err(error) => return Err(format!("publish_ready: {error}")),
        }
    }
    Err("publish retry attempts exhausted".to_owned())
}

/// Open one writer's durable state and run one full refresh/admit/drain/publish
/// pass. Used after the workload stops producing plays so no retained range or
/// acknowledgement is left for either writer.
pub fn settle_device(
    device: &Device,
    store: &TcpStore,
    trace: &mut RetryTrace,
) -> Result<Incremental, String> {
    let journal = device.active_journal()?;
    let pass =
        Incremental::open(&journal, store).map_err(|error| format!("settle open: {error}"))?;
    flush_pass(
        pass,
        &journal,
        store,
        device.installation,
        device.writer_id,
        DeviceId::from_uuid(device.writer_id),
        trace,
    )
    .map_err(|error| format!("settle flush: {error}"))
}

/// Settle both writers until neither has incoming ranges, pending operations
/// or a frozen publication left. Sequential settle passes converge because no
/// new plays are being admitted.
pub fn settle_pair(
    a: &Device,
    b: &Device,
    store_a: &TcpStore,
    store_b: &TcpStore,
    admin: &TcpStore,
    trace: &mut RetryTrace,
) -> Result<(), String> {
    let journal_a = a.active_journal()?;
    let journal_b = b.active_journal()?;
    for _ in 0..8 {
        let _ = settle_device(a, store_a, trace)?;
        let _ = settle_device(b, store_b, trace)?;
        let open_a = Incremental::open(&journal_a, admin)
            .map_err(|error| format!("settle check A: {error}"))?;
        let open_b = Incremental::open(&journal_b, admin)
            .map_err(|error| format!("settle check B: {error}"))?;
        let clean = !open_a.has_pending()
            && !open_b.has_pending()
            && open_a.remaining() == 0
            && open_b.remaining() == 0
            && open_a.state().writer.frozen().is_none()
            && open_b.state().writer.frozen().is_none();
        if clean {
            return Ok(());
        }
    }
    Err("two-writer settle did not converge".to_owned())
}

pub fn batch_window(per_play: bool) -> echo_core::application::object_store::batching::BatchWindow {
    if per_play {
        echo_core::application::object_store::batching::BatchWindow::new(
            NonZeroU32::MIN,
            Duration::ZERO,
        )
    } else {
        echo_core::application::object_store::batching::BatchWindow::new(
            NonZeroU32::new(BATCH_THRESHOLD).unwrap_or(NonZeroU32::MIN),
            Duration::from_millis(BATCH_INTERVAL_MS),
        )
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct HeadInfo {
    pub version: u64,
    pub mode: String,
    pub publish_id: String,
    pub resource_space_id: String,
    pub head_bytes: usize,
    pub receipts: BTreeMap<String, u64>,
    pub initial_complete: bool,
}

pub fn head_info(store: &TcpStore) -> Result<HeadInfo, String> {
    let snapshot = store
        .head(None)
        .map_err(|error| format!("head info: {error:?}"))?
        .ok_or_else(|| "head info requires a root".to_owned())?;
    let head = snapshot.head;
    let bytes = head
        .encode()
        .map_err(|error| format!("encode head: {error}"))?;
    Ok(HeadInfo {
        version: head.version,
        mode: format!("{:?}", head.mode),
        publish_id: head.publish_id.to_string(),
        resource_space_id: head.resource_space_id.to_string(),
        head_bytes: bytes.len(),
        receipts: head
            .receipts
            .iter()
            .map(|receipt| (receipt.writer_id.to_string(), receipt.batch_id))
            .collect(),
        initial_complete: head.initial_publish.complete,
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct CatalogFacts {
    pub summary: CatalogSummary,
    pub records: usize,
    pub stats_records: usize,
    pub stats_pages: usize,
    pub stats_counters: BTreeMap<String, BTreeMap<String, u64>>,
    pub resource_rows: Vec<ResourceFact>,
    pub song_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ResourceFact {
    pub digest: String,
    pub byte_len: u64,
    pub songs: Vec<String>,
}

pub fn catalog_facts(store: &TcpStore) -> Result<CatalogFacts, String> {
    let catalog = Catalog::load(store).map_err(|error| format!("catalog load: {error}"))?;
    let head = catalog.snapshot().head.clone();
    let mut summary = CatalogSummary {
        head_version: Some(head.version),
        head_mode: Some(format!("{:?}", head.mode)),
        initial_complete: Some(head.initial_publish.complete),
        ..CatalogSummary::default()
    };
    let mut stats_counters = BTreeMap::new();
    let mut resource_rows = Vec::new();
    let mut digests = std::collections::BTreeSet::new();
    let mut songs = Vec::new();
    let mut stats_records = 0usize;
    for record in catalog.records() {
        match record {
            Record::Song { song_id, audio, .. } => {
                summary.songs = summary.songs.saturating_add(1);
                songs.push(song_id.to_string());
                let _ = audio;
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
                resource_rows.push(ResourceFact {
                    digest: resource.digest.to_string(),
                    byte_len: resource.byte_len,
                    songs: resource.songs.iter().map(Uuid::to_string).collect(),
                });
            }
            Record::Statistics { song_id, counters } => {
                stats_records = stats_records.saturating_add(1);
                let mut row = BTreeMap::new();
                for counter in counters {
                    row.insert(counter.writer_id.to_string(), counter.count);
                }
                stats_counters.insert(song_id.to_string(), row);
            }
            _ => (),
        }
    }
    summary.unique_audio_digests = digests.len();
    let stats_pages = catalog
        .index(Kind::Statistics)
        .map_or(0, |index| index.ranges.len());
    songs.sort();
    resource_rows.sort_by(|left, right| left.digest.cmp(&right.digest));
    Ok(CatalogFacts {
        summary,
        records: catalog.records().count(),
        stats_records,
        stats_pages,
        stats_counters,
        resource_rows,
        song_ids: songs,
    })
}

pub fn stats_delta(before: &Stats, after: &Stats) -> Stats {
    let mut out = after.clone();
    out.total_requests = after.total_requests.saturating_sub(before.total_requests);
    out.head_gets = after.head_gets.saturating_sub(before.head_gets);
    out.conditional_head_gets = after
        .conditional_head_gets
        .saturating_sub(before.conditional_head_gets);
    out.head_missing = after.head_missing.saturating_sub(before.head_missing);
    out.head_unchanged = after.head_unchanged.saturating_sub(before.head_unchanged);
    out.root_writes = after.root_writes.saturating_sub(before.root_writes);
    out.root_writes_ok = after.root_writes_ok.saturating_sub(before.root_writes_ok);
    out.root_writes_changed = after
        .root_writes_changed
        .saturating_sub(before.root_writes_changed);
    out.root_write_bytes = after
        .root_write_bytes
        .saturating_sub(before.root_write_bytes);
    out.root_write_hashed_bytes = after
        .root_write_hashed_bytes
        .saturating_sub(before.root_write_hashed_bytes);
    out.page_gets = after.page_gets.saturating_sub(before.page_gets);
    out.page_get_bytes = after.page_get_bytes.saturating_sub(before.page_get_bytes);
    out.page_get_hashed_bytes = after
        .page_get_hashed_bytes
        .saturating_sub(before.page_get_hashed_bytes);
    out.page_puts = after.page_puts.saturating_sub(before.page_puts);
    out.page_put_bytes = after.page_put_bytes.saturating_sub(before.page_put_bytes);
    out.page_put_hashed_bytes = after
        .page_put_hashed_bytes
        .saturating_sub(before.page_put_hashed_bytes);
    out.content_opens = after.content_opens.saturating_sub(before.content_opens);
    out.content_open_missing = after
        .content_open_missing
        .saturating_sub(before.content_open_missing);
    out.content_open_bytes = after
        .content_open_bytes
        .saturating_sub(before.content_open_bytes);
    out.content_open_hashed_bytes = after
        .content_open_hashed_bytes
        .saturating_sub(before.content_open_hashed_bytes);
    out.content_creates = after.content_creates.saturating_sub(before.content_creates);
    out.content_create_changed = after
        .content_create_changed
        .saturating_sub(before.content_create_changed);
    out.content_upload_bytes = after
        .content_upload_bytes
        .saturating_sub(before.content_upload_bytes);
    out.content_create_hashed_bytes = after
        .content_create_hashed_bytes
        .saturating_sub(before.content_create_hashed_bytes);
    out.claim_reads = after.claim_reads.saturating_sub(before.claim_reads);
    out.claim_creates = after.claim_creates.saturating_sub(before.claim_creates);
    out.claim_replaces = after.claim_replaces.saturating_sub(before.claim_replaces);
    out.claim_deletes = after.claim_deletes.saturating_sub(before.claim_deletes);
    out.original_heads = after.original_heads.saturating_sub(before.original_heads);
    out.claim_bytes_read = after
        .claim_bytes_read
        .saturating_sub(before.claim_bytes_read);
    out.claim_bytes_written = after
        .claim_bytes_written
        .saturating_sub(before.claim_bytes_written);
    out.claim_hashed_bytes = after
        .claim_hashed_bytes
        .saturating_sub(before.claim_hashed_bytes);
    out.server_staging_writes = after
        .server_staging_writes
        .saturating_sub(before.server_staging_writes);
    out.server_staging_bytes = after
        .server_staging_bytes
        .saturating_sub(before.server_staging_bytes);
    out.server_staging_peak_bytes = after.server_staging_peak_bytes;
    out.server_disk_read_bytes = after
        .server_disk_read_bytes
        .saturating_sub(before.server_disk_read_bytes);
    out.server_disk_write_bytes = after
        .server_disk_write_bytes
        .saturating_sub(before.server_disk_write_bytes);
    out.upload_buffer_peak_bytes = after.upload_buffer_peak_bytes;
    out.object_lists = after.object_lists.saturating_sub(before.object_lists);
    out.object_heads = after.object_heads.saturating_sub(before.object_heads);
    out.object_reads = after.object_reads.saturating_sub(before.object_reads);
    out.object_deletes = after.object_deletes.saturating_sub(before.object_deletes);
    out.object_delete_bytes = after
        .object_delete_bytes
        .saturating_sub(before.object_delete_bytes);
    out.multipart_lists = after.multipart_lists.saturating_sub(before.multipart_lists);
    out.version_lists = after.version_lists.saturating_sub(before.version_lists);
    out
}

pub fn add_rusage(a: &Rusage, b: &Rusage) -> Rusage {
    Rusage {
        user_s: a.user_s + b.user_s,
        sys_s: a.sys_s + b.sys_s,
        cpu_s: a.cpu_s + b.cpu_s,
        max_rss_bytes: a.max_rss_bytes.max(b.max_rss_bytes),
        voluntary_ctx_switches: a
            .voluntary_ctx_switches
            .saturating_add(b.voluntary_ctx_switches),
        involuntary_ctx_switches: a
            .involuntary_ctx_switches
            .saturating_add(b.involuntary_ctx_switches),
        inblock_ops: a.inblock_ops.saturating_add(b.inblock_ops),
        outblock_ops: a.outblock_ops.saturating_add(b.outblock_ops),
        minor_page_faults: a.minor_page_faults.saturating_add(b.minor_page_faults),
        major_page_faults: a.major_page_faults.saturating_add(b.major_page_faults),
    }
}

pub fn fixture_scale(audio_bytes: usize) -> serde_json::Value {
    let requested = env_usize("ECHO_BUDGET_SONGS", 50_000);
    serde_json::json!({
        "songs": SONG_COUNT,
        "requested_songs_option": requested,
        "audio_bytes_each": audio_bytes,
        "audio_bytes_total": u64::try_from(SONG_COUNT * audio_bytes).unwrap_or(u64::MAX),
        "relation_to_songs": "sustained uses a fixed five-song fixture (same song, same-page different songs, cross-shard) and does not generate --songs songs",
        "layouts": {
            "same_song": "both writers play shared song S0",
            "same_page": "writer A plays S0 and writer B plays S1; S0 and S1 hash to the same statistics page slot",
            "cross_shard": "writer A plays S0 and writer B plays S2; S0 and S2 hash to different slots",
        },
        "plays_per_side": PLAYS_PER_SIDE,
        "plays_per_group": PLAYS_PER_SIDE * 2,
        "batch_window": {
            "threshold_plays": BATCH_THRESHOLD,
            "interval_ms": BATCH_INTERVAL_MS,
            "per_play": "BatchWindow::new(1, 0ms) + explicit flush after each play",
            "event_driven": "SavedPlays/Sync only; no timer polling",
        },
    })
}
