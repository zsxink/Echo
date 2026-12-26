//! Real wall-clock idle measurement plus enabled/disabled manual-sync control.
//!
//! The runtime runs over the real desktop composition root (SQLite, local
//! directory, secure-store double) and the loopback counting transport. The
//! idle window contains only `sleep(2)`: no runtime event, timer or poll is
//! injected, and every network counter must stay zero.

use super::client::{FileTransferSource, RealFiles, TcpStore};
use super::metrics::*;
use super::scenarios::*;
use echo_core::application::object_store::batching::BatchWindow;
use echo_core::application::object_store::incremental::Incremental;
use echo_core::application::object_store::recovery::Journal;
use echo_core::application::object_store::{Catalog, Change};
use echo_core::application::ports::object_store::{ContentStore, VersionStore};
use echo_core::application::ports::ContentHasher;
use echo_core::application::ports::{DeviceIdProvider, LibraryRepository, SongRepository};
use echo_core::application::read_accounting::ReadStage;
use echo_core::domain::entities::{LibraryRoot, Song};
use echo_core::domain::ids::{Revision, SongId};
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::{
    HybridLogicalClock, LibraryId, LibraryManifest, LibraryRelativePath, PortableRecord,
    PortableRecordEnvelope, SongRecord,
};
use echo_core::domain::object_store::evidence::FileEvidence;
use echo_core::domain::object_store::identity::{Audio, Basis, Mapping, Status};
use echo_core::domain::object_store::journal::{Body, Fact, Recovery};
use echo_core::domain::object_store::writer::Installation;
use echo_core::domain::object_store::{
    Digest, Head, Mode, Outcome, Receipt, Record, Resource, ResourceKind,
};
use echo_core::infrastructure::filesystem::RootRegistry;
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_core::{LibraryRootId, RelativeMediaPath};
use echo_desktop::platform::sync_security::{MemorySecretStore, SecretHandle};
use echo_desktop::runtime::app::assemble;
use echo_desktop::runtime::object_store::{
    CredentialScope, EventOutcome, IgnoreReason, ObjectStoreAddressing, ObjectStoreConfig,
    ObjectStoreCredential, ObjectStoreEndpoint, ObjectStoreEvent, ObjectStorePhase,
    ObjectStoreRoundContext, ObjectStoreRuntime, ObjectStoreRuntimeDeps, ObjectStoreRuntimeError,
    ObjectStoreRuntimeOptions, ObjectStoreSession, ObjectStoreTransport, ObjectStoreVault,
    RoundOutcome, WaitOutcome,
};
use std::io::Cursor;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

const SHARED_LIBRARY: Uuid = Uuid::from_u128(0x6F00);
const REMOTE_WRITER: Uuid = Uuid::from_u128(0x6F01);
const WRITER: Uuid = Uuid::from_u128(0x6F02);
const LOCAL_SONG: Uuid = Uuid::from_u128(0x6101);
const SHARED_SONG: Uuid = Uuid::from_u128(0x6201);

struct TcpTransport {
    store: Arc<TcpStore>,
    files: Arc<RealFiles>,
    connects: Arc<AtomicU64>,
}

impl ObjectStoreTransport for TcpTransport {
    fn connect(
        &self,
        _config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        _context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        if credential.scope() != CredentialScope::Sync {
            return Err(ObjectStoreRuntimeError::Transport(
                "unexpected object-store credential scope".into(),
            ));
        }
        self.connects.fetch_add(1, Ordering::SeqCst);
        Ok(ObjectStoreSession {
            version: self.store.clone(),
            content: Some(self.store.clone()),
            originals: Some(self.files.clone()),
            download: Some(self.files.clone()),
            maintenance: None,
            claims: Some(self.store.clone()),
            upload: Some(Arc::new(FileTransferSource::new(
                self.store.clone(),
                self.files.clone(),
            ))),
        })
    }
}

struct CountingHasher {
    inner: Arc<dyn ContentHasher>,
    calls: Arc<AtomicU64>,
}

impl ContentHasher for CountingHasher {
    fn hash(
        &self,
        root: LibraryRootId,
        path: &RelativeMediaPath,
    ) -> Result<String, echo_core::error::Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.hash(root, path)
    }

    fn hash_of_bytes(&self, bytes: &[u8]) -> String {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.hash_of_bytes(bytes)
    }

    fn hash_stage(
        &self,
        root: LibraryRootId,
        path: &RelativeMediaPath,
        stage: ReadStage,
    ) -> Result<String, echo_core::error::Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.hash_stage(root, path, stage)
    }
}

fn cpu_ms(seconds: f64) -> u64 {
    Duration::try_from_secs_f64(seconds.max(0.0)).map_or(u64::MAX, |duration| {
        u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
    })
}

#[allow(clippy::too_many_lines)] // One exhaustive post-idle quietness assertion set.
fn check_post_quiet(
    checks: &mut Checks,
    expected_requests: u64,
    expected_head_gets: u64,
    client: &Stats,
    server: &Stats,
    files: &FileStats,
) {
    checks.eq_u64(
        "post.client.requests",
        expected_requests,
        client.total_requests,
    );
    checks.eq_u64(
        "post.server.requests",
        expected_requests,
        server.total_requests,
    );
    checks.eq_u64(
        "post.client.head_gets",
        expected_head_gets,
        client.head_gets,
    );
    checks.eq_u64(
        "post.server.head_gets",
        expected_head_gets,
        server.head_gets,
    );
    checks.eq_u64("post.client.page_gets", 0, client.page_gets);
    checks.eq_u64("post.server.page_gets", 0, server.page_gets);
    checks.eq_u64("post.client.claims", 0, client.claim_requests());
    checks.eq_u64("post.server.claims", 0, server.claim_requests());
    checks.eq_u64("post.client.root_writes", 0, client.root_writes);
    checks.eq_u64("post.server.root_writes", 0, server.root_writes);
    checks.eq_u64("post.client.root_write_bytes", 0, client.root_write_bytes);
    checks.eq_u64("post.server.root_write_bytes", 0, server.root_write_bytes);
    checks.eq_u64("post.client.content_opens", 0, client.content_opens);
    checks.eq_u64("post.server.content_opens", 0, server.content_opens);
    checks.eq_u64("post.client.content_creates", 0, client.content_creates);
    checks.eq_u64("post.server.content_creates", 0, server.content_creates);
    checks.eq_u64(
        "post.client.content_upload_bytes",
        0,
        client.content_upload_bytes,
    );
    checks.eq_u64(
        "post.server.content_upload_bytes",
        0,
        server.content_upload_bytes,
    );
    checks.eq_u64(
        "post.client.content_open_bytes",
        0,
        client.content_open_bytes,
    );
    checks.eq_u64(
        "post.server.content_open_bytes",
        0,
        server.content_open_bytes,
    );
    let client_hashed = client
        .page_put_hashed_bytes
        .saturating_add(client.page_get_hashed_bytes)
        .saturating_add(client.content_create_hashed_bytes)
        .saturating_add(client.content_open_hashed_bytes);
    checks.eq_u64("post.client.hashed_bytes", 0, client_hashed);
    let server_hashed = server
        .root_write_hashed_bytes
        .saturating_add(server.page_put_hashed_bytes)
        .saturating_add(server.page_get_hashed_bytes)
        .saturating_add(server.content_create_hashed_bytes)
        .saturating_add(server.content_open_hashed_bytes)
        .saturating_add(server.claim_hashed_bytes);
    checks.eq_u64("post.server.hashed_bytes", 0, server_hashed);
    checks.eq_u64("post.files.original_opens", 0, files.original_opens);
    checks.eq_u64(
        "post.files.original_read_bytes",
        0,
        files.original_read_bytes,
    );
    checks.eq_u64(
        "post.files.download_stage_writes",
        0,
        files.download_stage_writes,
    );
    checks.eq_u64(
        "post.files.download_stage_bytes",
        0,
        files.download_stage_bytes,
    );
    checks.eq_u64(
        "post.files.download_publish_count",
        0,
        files.download_publish_count,
    );
    checks.eq_u64(
        "post.files.download_verify_bytes",
        0,
        files.download_verify_bytes,
    );
    checks.eq_u64(
        "post.files.download_hashed_bytes",
        0,
        files
            .download_verify_hashed_bytes
            .saturating_add(files.download_restore_hashed_bytes),
    );
}

#[allow(clippy::too_many_lines)] // One complete idle scenario with real wall-clock window.
pub fn run(store: &Arc<TcpStore>) -> Result<(), String> {
    let store = Arc::clone(store);
    let mode = std::env::var("ECHO_BUDGET_IDLE_MODE").unwrap_or_else(|_| "enabled".to_owned());
    let enabled = match mode.as_str() {
        "enabled" => true,
        "disabled" => false,
        other => return Err(format!("unknown ECHO_BUDGET_IDLE_MODE: {other}")),
    };
    let idle_seconds = env_u64("ECHO_BUDGET_IDLE_SECONDS", 0);
    let audio_len = env_usize("ECHO_BUDGET_AUDIO_BYTES", 2048).max(1);
    let run = run_index();
    let started_unix = wall_unix_seconds();

    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let library_path = dir.path().join("library");
    std::fs::create_dir_all(&library_path).map_err(|error| error.to_string())?;
    let root = LibraryRootId::from_uuid(Uuid::from_u128(0x6F10));
    let local = LibraryId::from_uuid(Uuid::from_u128(0x6F11));
    let routed = assemble(&dir.path().join("echo.sqlite"), &dir.path().join("covers"))
        .map_err(|error| format!("assemble: {error}"))?;
    let deps = routed.deps;
    let database: Arc<SqliteDatabase> = routed.database;
    let registry: RootRegistry = routed.registry;
    registry.register(root, &library_path);
    LibraryRepository::upsert(
        database.as_ref(),
        &LibraryRoot::new(root, library_path.clone(), true, true),
    )
    .map_err(|error| format!("root upsert: {error}"))?;
    deps.control
        .write_manifest(root, &LibraryManifest::new(local, "budget-idle"))
        .map_err(|error| format!("manifest: {error}"))?;
    deps.fs
        .establish_write_capability(root)
        .map_err(|error| format!("write capability: {error}"))?;

    let audio_bytes = audio_for(0, audio_len);
    let audio_digest = Digest::of(&audio_bytes);
    let audio_len_u64 = u64::try_from(audio_bytes.len()).map_err(|error| error.to_string())?;

    // Seed a Normal shared library with one song and its audio blob.
    let mut seeded_head: Head = shared_head(SHARED_LIBRARY, REMOTE_WRITER);
    seeded_head.version = 99;
    publish_shared_head(&store, &seeded_head)?;
    let mut remote =
        Catalog::load(store.as_ref()).map_err(|error| format!("catalog load: {error}"))?;
    let mut next = remote
        .snapshot()
        .head
        .next()
        .map_err(|error| format!("head next: {error}"))?;
    next.mode = Mode::Normal;
    next.initial_publish.complete = true;
    next.receipts = vec![Receipt {
        writer_id: REMOTE_WRITER,
        batch_id: 1,
        intent_hash: Digest::of(&next.version.to_le_bytes()),
        result: Outcome::Applied,
        result_version: next.version,
    }];
    let resource = Resource {
        digest: audio_digest,
        byte_len: audio_len_u64,
        resource_space_id: next.resource_space_id,
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![SHARED_SONG],
    };
    let changes = vec![
        Change::from(Record::Resource {
            resource: resource.clone(),
        }),
        Change::from(Record::Song {
            song_id: SHARED_SONG,
            audio: audio_digest,
            path: RelativeMediaPath::new("song.flac").map_err(|error| error.to_string())?,
            added_at: 1,
            title: Some("Idle budget song".into()),
            artist: None,
            album: None,
            lyrics: None,
            cover: None,
        }),
    ];
    let plan = remote
        .prepare(store.as_ref(), next, changes)
        .map_err(|error| format!("catalog prepare: {error}"))?;
    plan.publish(&mut remote, store.as_ref())
        .map_err(|error| format!("catalog publish: {error}"))?;
    let head = store
        .head(None)
        .map_err(|error| format!("head after seed: {error:?}"))?
        .ok_or_else(|| "seeded head missing".to_owned())?
        .head;
    store
        .create(&resource, &mut Cursor::new(&audio_bytes))
        .map_err(|error| format!("seed audio: {error:?}"))?;

    // Bind the local installation and materialize the mapped local song.
    let vault_store = Arc::new(MemorySecretStore::default());
    let vault = ObjectStoreVault::new(vault_store.clone());
    let secret = vault
        .ensure_installation_secret(root, local)
        .map_err(|error| format!("installation secret: {error}"))?;
    let installation = Installation::load(root, local, secret)
        .map_err(|error| format!("installation: {error}"))?;
    let state = Recovery::new(
        local,
        installation
            .start(WRITER, &head)
            .map_err(|error| format!("installation start: {error}"))?,
    );
    let journal = Journal {
        control: deps.control.as_ref(),
        projection: database.as_ref(),
        root,
        scope: state.scope,
        installation,
    };
    let mapping = Mapping {
        local: LOCAL_SONG,
        shared: SHARED_SONG,
        audio: Audio {
            digest: audio_digest,
            byte_len: audio_len_u64,
        },
        basis: Basis::UniqueAudio,
        status: Status::Confirmed,
        version: head.version,
        publish_id: head.publish_id,
    };
    let binding = LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::Recovery, vec![]);
    journal
        .commit(None, &state, binding)
        .map_err(|error| format!("binding commit: {error}"))?;
    let mut identity = LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::Recovery, vec![]);
    identity.state.push(
        Fact::change(state.scope, Body::Identity { mapping }).map_err(|error| error.to_string())?,
    );
    journal
        .commit(Some(&state), &state, identity)
        .map_err(|error| format!("identity commit: {error}"))?;
    let device = database.current_device_id();
    let mut pass = Incremental::open(&journal, store.as_ref())
        .map_err(|error| format!("incremental open: {error}"))?;
    while pass
        .apply_next(&journal, |incoming, map| {
            let mut records = Vec::new();
            for record in incoming.local_records(map)? {
                if let Record::Song {
                    song_id,
                    audio,
                    path,
                    title,
                    artist,
                    album,
                    ..
                } = record
                {
                    records.push(PortableRecord::Song(SongRecord {
                        song_uuid: song_id,
                        revision: Revision::INITIAL,
                        updated_by_device_id: device,
                        hlc: HybridLogicalClock::new(1, 0),
                        media_path: LibraryRelativePath::new(&format!(
                            "media/{}",
                            path.normalized()
                        ))?,
                        content_hash: audio.to_string(),
                        added_at: 1,
                        title,
                        artist,
                        album,
                    }));
                }
            }
            Ok(Some(LibraryBatch::new(
                Uuid::new_v4(),
                local,
                ChangeOrigin::Remote,
                records
                    .into_iter()
                    .map(|record| PortableRecordEnvelope::new(record, None))
                    .collect::<Result<Vec<_>, _>>()?,
            )))
        })
        .map_err(|error| format!("incremental apply: {error}"))?
    {}
    let committed = pass
        .finish(&journal, store.as_ref(), true)
        .map_err(|error| format!("incremental finish: {error}"))?;
    if !committed {
        return Err("local materialization did not commit".into());
    }
    let local_path =
        RelativeMediaPath::new("media/song.flac").map_err(|error| error.to_string())?;
    SongRepository::upsert(
        database.as_ref(),
        &Song::new(
            SongId::from_uuid(LOCAL_SONG),
            root,
            local_path.clone(),
            Revision::INITIAL,
        ),
    )
    .map_err(|error| format!("local song upsert: {error}"))?;
    let local_file = library_path.join("media/song.flac");
    if let Some(parent) = local_file.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(&local_file, &audio_bytes).map_err(|error| error.to_string())?;
    // Seed the same process-local trusted evidence that a real scan/import
    // leaves behind, so the post-idle manual sync can reuse the verified
    // digest without reading the audio body again (OS-06).
    let stamp = deps
        .fs
        .file_stamp(root, &local_path)
        .map_err(|error| format!("local file stamp: {error}"))?;
    let evidence_version = deps
        .control
        .durability()
        .and_then(|durability| durability.persisted_head_sequence(root).ok().flatten())
        .unwrap_or(0);
    if let Some(trusted) = deps.fs.trusted_files() {
        trusted.record_if_missing(FileEvidence::new(
            root,
            deps.ids.new_operation_id(),
            local_path,
            evidence_version,
            stamp,
            Digest::of(&audio_bytes),
        ));
    }

    // Build the real runtime over the loopback transport and the real scan deps.
    let files = Arc::new(RealFiles::new(library_path));
    let connects = Arc::new(AtomicU64::new(0));
    let hasher_calls = Arc::new(AtomicU64::new(0));
    let observer_calls = Arc::new(AtomicU64::new(0));
    let transport = Arc::new(TcpTransport {
        store: store.clone(),
        files: files.clone(),
        connects: connects.clone(),
    });
    let mut scan = (*deps).clone();
    scan.hasher = Arc::new(CountingHasher {
        inner: deps.hasher.clone(),
        calls: hasher_calls.clone(),
    });
    let scan = Arc::new(scan);
    let observer_slot = observer_calls.clone();
    let options = ObjectStoreRuntimeOptions {
        batch_window: BatchWindow::new(
            NonZeroU32::new(4).ok_or_else(|| "batch threshold must be non-zero".to_owned())?,
            Duration::from_millis(500),
        ),
        background_budget: Duration::from_millis(120),
        exit_budget: Duration::from_millis(120),
        status_observer: Some(Arc::new(move |_status| {
            observer_slot.fetch_add(1, Ordering::SeqCst);
        })),
        initial_batch_size: 64,
    };
    let runtime = ObjectStoreRuntime::new(
        ObjectStoreRuntimeDeps {
            control: deps.control.clone(),
            projection: database.clone(),
            libraries: database.clone(),
            devices: deps.device_id.clone(),
            vault: ObjectStoreVault::new(vault_store),
            transport,
            scan,
        },
        options,
    );
    let endpoint = ObjectStoreEndpoint::new(
        "https://objects.example.test",
        "us-test-1",
        "echo-test",
        "libraries",
        ObjectStoreAddressing::Path,
    );
    let sync_handle = SecretHandle::new("budget-sync-cred").map_err(|error| error.to_string())?;
    let mut config = ObjectStoreConfig::new(endpoint, sync_handle.clone(), None);
    config.enabled = enabled;
    vault
        .save_credential(
            &sync_handle,
            &ObjectStoreCredential::new(
                "budget-sync-access",
                "budget-sync-secret-not-real",
                CredentialScope::Sync,
            )
            .map_err(|error| format!("credential: {error}"))?,
        )
        .map_err(|error| format!("save credential: {error}"))?;
    runtime
        .configure(root, &config)
        .map_err(|error| format!("configure: {error}"))?;
    let status_before = runtime.refresh_status();
    let phase_before = format!("{:?}", status_before.phase);

    // Idle window: only a real sleep. Reset every counter before it.
    store.reset().map_err(|error| format!("reset: {error:?}"))?;
    files.reset_stats();
    connects.store(0, Ordering::SeqCst);
    hasher_calls.store(0, Ordering::SeqCst);
    observer_calls.store(0, Ordering::SeqCst);
    let rusage_before = rusage()?;
    let idle_started = Instant::now();
    let slept = idle_sleep(Duration::from_secs(idle_seconds));
    let idle_wall_ms = elapsed_ms(idle_started);
    let idle_rusage = Rusage::between(rusage_before, rusage()?);
    let client_idle = store.stats();
    let server_idle = capture_server(&store)?;
    let idle_files = files.stats();
    let idle_connects = connects.load(Ordering::SeqCst);
    let idle_hasher = hasher_calls.load(Ordering::SeqCst);
    let idle_observer = observer_calls.load(Ordering::SeqCst);
    let status_after_idle = runtime.status();

    // Control: a manual sync after idle. Enabled must do one real round;
    // disabled must ignore without connecting, hashing or scanning.
    store
        .reset()
        .map_err(|error| format!("post reset: {error:?}"))?;
    files.reset_stats();
    connects.store(0, Ordering::SeqCst);
    hasher_calls.store(0, Ordering::SeqCst);
    observer_calls.store(0, Ordering::SeqCst);
    let post_rusage_before = rusage()?;
    let post_started = Instant::now();
    let event_outcome = runtime.notify(ObjectStoreEvent::ManualSync);
    let wait_outcome = runtime.wait(Duration::from_secs(30));
    let post_wall_ms = elapsed_ms(post_started);
    let post_rusage = Rusage::between(post_rusage_before, rusage()?);
    let client_post = store.stats();
    let server_post = capture_server(&store)?;
    let post_files = files.stats();
    let post_connects = connects.load(Ordering::SeqCst);
    let post_hasher = hasher_calls.load(Ordering::SeqCst);
    let post_observer = observer_calls.load(Ordering::SeqCst);
    let status_after_post = runtime.status();

    let catalog = load_catalog_data(&store)?;
    let local_songs = deps
        .songs
        .all_in_root(root)
        .map_err(|error| format!("local songs: {error}"))?;
    let local_paths: Vec<String> = local_songs
        .iter()
        .map(|song| song.path().normalized().to_owned())
        .collect();
    let summary = &catalog.summary;
    let resource_songs_max = summary.resource_songs_max;
    let resource_songs_total = summary.resource_songs_total;
    let single = summary.resources_single_song;
    let unique = summary.unique_audio_digests;
    let audio_resources = summary.audio_resources;
    let catalog_songs = summary.songs;
    let catalog_bytes = summary.audio_resource_bytes;
    let catalog_head_mode = summary.head_mode.clone().unwrap_or_default();
    let catalog_initial_complete = summary.initial_complete.unwrap_or(false);
    let local_song_count = local_songs.len();

    let mut checks = Checks::new();
    checks.ge_u64(
        "idle.elapsed_ms",
        idle_seconds.saturating_mul(1000),
        idle_wall_ms,
    );
    checks.eq_u64("idle.client.requests", 0, client_idle.total_requests);
    checks.eq_u64("idle.server.requests", 0, server_idle.stats.total_requests);
    checks.eq_u64("idle.client.head_gets", 0, client_idle.head_gets);
    checks.eq_u64("idle.server.head_gets", 0, server_idle.stats.head_gets);
    checks.eq_u64("idle.server.root_writes", 0, server_idle.stats.root_writes);
    checks.eq_u64("idle.server.page_gets", 0, server_idle.stats.page_gets);
    checks.eq_u64("idle.server.page_puts", 0, server_idle.stats.page_puts);
    checks.eq_u64(
        "idle.server.content_opens",
        0,
        server_idle.stats.content_opens,
    );
    checks.eq_u64(
        "idle.server.content_creates",
        0,
        server_idle.stats.content_creates,
    );
    checks.eq_u64("idle.server.claims", 0, server_idle.stats.claim_requests());
    checks.eq_u64(
        "idle.server.disk_read",
        0,
        server_idle.stats.server_disk_read_bytes,
    );
    checks.eq_u64(
        "idle.server.disk_write",
        0,
        server_idle.stats.server_disk_write_bytes,
    );
    checks.eq_u64(
        "idle.server.staging",
        0,
        server_idle.stats.server_staging_bytes,
    );
    checks.eq_u64(
        "idle.client.upload_bytes",
        0,
        client_idle.content_upload_bytes,
    );
    checks.eq_u64("idle.connects", 0, idle_connects);
    checks.eq_u64("idle.hasher_calls", 0, idle_hasher);
    checks.eq_u64("idle.observer_callbacks", 0, idle_observer);
    checks.eq_u64("idle.files.original_opens", 0, idle_files.original_opens);
    checks.eq_u64(
        "idle.files.original_read",
        0,
        idle_files.original_read_bytes,
    );
    checks.eq_u64(
        "idle.files.download_stage",
        0,
        idle_files.download_stage_bytes,
    );
    checks.eq_u64(
        "idle.files.download_publish",
        0,
        idle_files.download_publish_count,
    );
    checks.eq_bool(
        "idle.status.last_round_unchanged",
        true,
        status_after_idle.last_round == status_before.last_round,
    );
    checks.eq_bool(
        "idle.status.active_round_none",
        true,
        status_after_idle.active_round.is_none(),
    );
    checks.eq_bool(
        "idle.status.last_round_none",
        true,
        status_after_idle.last_round.is_none(),
    );
    checks.eq_bool(
        "idle.status.phase",
        true,
        status_after_idle.phase
            == if enabled {
                ObjectStorePhase::Idle
            } else {
                ObjectStorePhase::Disabled
            },
    );
    checks.eq_bool("idle.status.enabled", enabled, status_after_idle.enabled);
    checks.le_u64("idle.client.cpu_ms", 100, cpu_ms(idle_rusage.cpu_s));
    checks.le_u64(
        "idle.server.cpu_ms",
        100,
        cpu_ms(server_idle.window_rusage.cpu_s),
    );
    let idle_client_ctx = idle_rusage
        .voluntary_ctx_switches
        .saturating_add(idle_rusage.involuntary_ctx_switches);
    let idle_server_ctx = server_idle
        .window_rusage
        .voluntary_ctx_switches
        .saturating_add(server_idle.window_rusage.involuntary_ctx_switches);
    checks.le_u64("idle.client.context_switches", 8, idle_client_ctx);
    checks.le_u64("idle.server.context_switches", 8, idle_server_ctx);

    let summary_outcome = match &wait_outcome {
        WaitOutcome::Completed(summary) => Some(summary.clone()),
        _ => None,
    };
    if enabled {
        checks.eq_bool(
            "post.event_started",
            true,
            matches!(
                event_outcome,
                EventOutcome::Started(_) | EventOutcome::Coalesced(_)
            ),
        );
        checks.eq_bool(
            "post.round_synced",
            true,
            summary_outcome
                .as_ref()
                .is_some_and(|summary| matches!(summary.outcome, RoundOutcome::Synced { .. })),
        );
        checks.eq_u64("post.connects", 1, post_connects);
        checks.eq_u64("post.hasher_calls", 0, post_hasher);
        check_post_quiet(
            &mut checks,
            1,
            1,
            &client_post,
            &server_post.stats,
            &post_files,
        );
        checks.eq_bool(
            "post.status.idle",
            true,
            status_after_post.phase == ObjectStorePhase::Idle,
        );
        checks.eq_bool(
            "post.status.last_round_some",
            true,
            status_after_post.last_round.is_some(),
        );
    } else {
        checks.eq_bool(
            "post.event_disabled",
            true,
            matches!(event_outcome, EventOutcome::Ignored(IgnoreReason::Disabled)),
        );
        checks.eq_bool(
            "post.wait_idle",
            true,
            matches!(wait_outcome, WaitOutcome::Idle),
        );
        checks.eq_u64("post.connects", 0, post_connects);
        checks.eq_u64("post.hasher_calls", 0, post_hasher);
        check_post_quiet(
            &mut checks,
            0,
            0,
            &client_post,
            &server_post.stats,
            &post_files,
        );
        checks.eq_bool(
            "post.status.disabled",
            true,
            status_after_post.phase == ObjectStorePhase::Disabled,
        );
    }
    checks.eq_usize("catalog.songs", 1, catalog_songs);
    checks.eq_usize("catalog.audio_resources", 1, audio_resources);
    checks.eq_usize("catalog.unique_digests", 1, unique);
    checks.eq_usize("catalog.single_song", 1, single);
    checks.eq_usize("catalog.resource_songs_total", 1, resource_songs_total);
    checks.eq_usize("catalog.resource_songs_max", 1, resource_songs_max);
    checks.eq_u64("catalog.audio_bytes", audio_len_u64, catalog_bytes);
    checks.eq_bool(
        "catalog.head_mode_normal",
        true,
        catalog_head_mode == "Normal",
    );
    checks.eq_bool("catalog.initial_complete", true, catalog_initial_complete);
    checks.eq_usize("local.songs", 1, local_song_count);
    checks.eq_bool(
        "local.path",
        true,
        local_paths == vec!["media/song.flac".to_owned()],
    );
    let checks = checks.finish()?;
    let self_check = ensure_self_check(&store)?;

    let idle_secs = slept.as_secs_f64();
    let post_secs = summary_outcome.as_ref().map_or_else(
        || format!("{wait_outcome:?}"),
        |summary| format!("{:?}", summary.outcome),
    );
    let notes = vec![
        "server backend is the loopback counting stand-in (memory head/claims, temp-file objects/pages), not RustFS".to_owned(),
        "runtime uses the real desktop composition root (SQLite, local directory, real BLAKE3 hasher); the local control plane and SQLite are not byte-counted".to_owned(),
        "wakeups are unavailable: getrusage reports context switches only, and the idle window injects no timer or polling event".to_owned(),
        "max_rss_bytes is the process high-water mark for the whole process lifetime, not a window peak".to_owned(),
    ];
    let report = ScenarioReport {
        scenario: format!("idle_{mode}"),
        run_index: run,
        started_unix,
        wall_ms: idle_wall_ms,
        songs: 1,
        audio_bytes_each: audio_bytes.len(),
        batch_size: 1,
        client_stats: client_idle,
        server_stats: server_idle.stats.clone(),
        server_window_rusage: server_idle.window_rusage,
        server_process_rusage: server_idle.process_rusage,
        client_rusage: idle_rusage,
        client_process_rusage: rusage()?,
        file_stats: idle_files,
        control_stats: ControlStats::default(),
        object_counts: server_idle.object_counts,
        fixture: FixtureMetrics::default(),
        catalog: catalog.summary,
        checks,
        details: serde_json::json!({
            "mode": mode,
            "enabled": enabled,
            "idle_seconds": idle_seconds,
            "idle_slept_seconds": idle_secs,
            "idle_wall_ms": idle_wall_ms,
            "idle_connects": idle_connects,
            "idle_hasher_calls": idle_hasher,
            "idle_observer_callbacks": idle_observer,
            "idle_client_context_switches": idle_client_ctx,
            "idle_server_context_switches": idle_server_ctx,
            "status_before": format!("{status_before:?}"),
            "status_after_idle": format!("{status_after_idle:?}"),
            "post": {
                "event": format!("{event_outcome:?}"),
                "wait": post_secs,
                "wall_ms": post_wall_ms,
                "connects": post_connects,
                "hasher_calls": post_hasher,
                "observer_callbacks": post_observer,
                "client_stats": client_post,
                "server_stats": server_post.stats,
                "server_window_rusage": server_post.window_rusage,
                "server_process_rusage": server_post.process_rusage,
                "client_rusage": post_rusage,
                "file_stats": post_files,
                "status": format!("{status_after_post:?}"),
            },
            "local_song_paths": local_paths,
            "phase_before": phase_before,
            "server_backend": SERVER_BACKEND,
            "wakeups": "unavailable (getrusage reports context switches only)",
        }),
        counter_self_check: self_check,
        server_backend: SERVER_BACKEND.to_owned(),
        notes,
    };
    write_report(&report)
}
