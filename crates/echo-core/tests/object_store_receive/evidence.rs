//! Trusted file evidence, read accounting and rebuild scenarios for receive.
use super::*;

use echo_core::application::local_activity::LocalActivity;
use echo_core::application::object_store::evidence::EvidenceState;
use echo_core::application::ports::{
    FileEvent, FileEventKind, LibraryFileEvidence, MediaProbe, MetadataReader, ProbeOutcome,
    SongRepository,
};
use echo_core::application::read_accounting::ReadStage;
use echo_core::application::scan::{ScanConfig, ScanDeps, ScanSupervisor, StartScan};
use echo_core::application::watch::{EventOutcome, WatchCallbacks, WatchCoordinator};
use echo_core::domain::entities::SongAvailability;
use echo_core::domain::ids::{RelativeMediaPath, SongId};
use echo_core::domain::media::ParsedMetadata;
use echo_core::infrastructure::core::{UuidV4Generator, WallClock};
use echo_core::infrastructure::filesystem::{Blake3ContentHasher, RootConstrainedFileSystem};
use echo_core::infrastructure::metadata::{
    DiskCoverCache, LoftyMetadataReader, LrcLyricsParser, SymphoniaMediaProbe,
};
use std::time::{Duration, SystemTime};

const OTHER_AUDIO: &[u8] = include_bytes!("../../../../fixtures/audio/tone-short.flac");
const OTHER: &str = "media/other.flac";

impl Fixture {
    fn media_path(path: &str) -> RelativeMediaPath {
        RelativeMediaPath::new(path).unwrap()
    }
    fn event(&self, path: &str, kind: FileEventKind) -> FileEvent {
        FileEvent {
            root: self.root,
            path: Self::media_path(path),
            kind,
        }
    }
    fn scan_deps(&self, trace: &MediaTrace) -> Arc<ScanDeps> {
        self.scan_deps_for(&self.registry, &self.db, self.control.clone(), trace)
    }
    fn scan_deps_for(
        &self,
        registry: &RootRegistry,
        db: &Arc<SqliteDatabase>,
        control: RootControlPlane,
        trace: &MediaTrace,
    ) -> Arc<ScanDeps> {
        let registry = registry.clone();
        let db = db.clone();
        let control = Arc::new(control);
        db.configure_library_control(control.clone());
        let cover_cache = DiskCoverCache::new(self.dir.path().join("covers")).unwrap();
        Arc::new(ScanDeps {
            activity: Arc::new(LocalActivity::default()),
            history: Some(db.clone()),
            roots: db.clone(),
            songs: db.clone(),
            catalog: db.clone(),
            playlists: db.clone(),
            lyrics: db.clone(),
            covers: db.clone(),
            runs: db.clone(),
            uow: db.clone(),
            journal: db.clone(),
            fs: Arc::new(RootConstrainedFileSystem::new(registry.clone())),
            probe: Arc::new(CountingProbe {
                inner: SymphoniaMediaProbe::new(registry.clone()),
                trace: trace.clone(),
            }),
            metadata: Arc::new(CountingMetadata {
                inner: LoftyMetadataReader::new(registry.clone()),
                trace: trace.clone(),
            }),
            hasher: Arc::new(Blake3ContentHasher::new(registry)),
            lyrics_parser: Arc::new(LrcLyricsParser),
            cover_cache: Arc::new(cover_cache),
            control,
            device_id: db.clone(),
            sync: db,
            ids: Arc::new(UuidV4Generator),
            clock: Arc::new(WallClock::new()),
            config: ScanConfig {
                worker_threads: 1,
                ..ScanConfig::default()
            },
        })
    }
    fn watcher(&self, trace: &MediaTrace) -> (WatchCoordinator, Arc<ScanDeps>) {
        let deps = self.scan_deps(trace);
        let watcher = WatchCoordinator::new(
            deps.clone(),
            Arc::new(ScanSupervisor::new()),
            WatchCallbacks::noop(),
        );
        (watcher, deps)
    }
}

#[derive(Clone, Default)]
struct MediaTrace {
    probe: Arc<Mutex<Vec<String>>>,
    metadata: Arc<Mutex<Vec<String>>>,
}

impl MediaTrace {
    fn probe_calls(&self) -> Vec<String> {
        self.probe.lock().unwrap().clone()
    }
    fn metadata_calls(&self) -> Vec<String> {
        self.metadata.lock().unwrap().clone()
    }
    fn clear(&self) {
        self.probe.lock().unwrap().clear();
        self.metadata.lock().unwrap().clear();
    }
}

struct CountingProbe {
    inner: SymphoniaMediaProbe,
    trace: MediaTrace,
}

impl MediaProbe for CountingProbe {
    fn probe(&self, root: LibraryRootId, path: &RelativeMediaPath) -> Result<ProbeOutcome, Local> {
        self.trace
            .probe
            .lock()
            .unwrap()
            .push(path.normalized().to_owned());
        self.inner.probe(root, path)
    }

    fn probe_bytes(&self, content: &[u8], extension: Option<&str>) -> Result<ProbeOutcome, Local> {
        self.inner.probe_bytes(content, extension)
    }
}

struct CountingMetadata {
    inner: LoftyMetadataReader,
    trace: MediaTrace,
}

impl MetadataReader for CountingMetadata {
    fn read(&self, root: LibraryRootId, path: &RelativeMediaPath) -> Result<ParsedMetadata, Local> {
        self.trace
            .metadata
            .lock()
            .unwrap()
            .push(path.normalized().to_owned());
        self.inner.read(root, path)
    }

    fn read_bytes(&self, content: &[u8]) -> Result<ParsedMetadata, Local> {
        self.inner.read_bytes(content)
    }
}

fn stage_bytes(
    accounting: &echo_core::application::read_accounting::ReadAccounting,
    stage: ReadStage,
) -> u64 {
    accounting.bytes(stage)
}

fn all_local_stages_zero(accounting: &echo_core::application::read_accounting::ReadAccounting) {
    for stage in ReadStage::ALL {
        assert_eq!(
            stage_bytes(accounting, stage),
            0,
            "stage {} unexpectedly read bytes",
            stage.as_str()
        );
    }
}

fn replaced_audio() -> Vec<u8> {
    let mut bytes = AUDIO.to_vec();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    assert_eq!(bytes.len(), AUDIO.len());
    assert_ne!(Digest::of(&bytes), Digest::of(AUDIO));
    bytes
}

fn write_replacement(f: &Fixture, in_place: bool, bytes: &[u8]) {
    let target = f.path(TARGET);
    let path = if in_place {
        target.clone()
    } else {
        let temporary = target.with_extension("replacement");
        fs::write(&temporary, bytes).unwrap();
        temporary
    };
    if in_place {
        fs::write(&path, bytes).unwrap();
    }
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
        .unwrap();
    file.sync_all().unwrap();
    drop(file);
    if !in_place {
        fs::rename(&path, &target).unwrap();
    }
}

#[test]
fn trusted_evidence_reused_by_watcher_without_audio_reads() {
    let f = Fixture::new();
    f.run(&full()).unwrap();
    let path = Fixture::media_path(TARGET);
    let digest = Digest::of(AUDIO);
    let digest_hex = digest.to_string();
    let accounting = f.registry.accounting();
    assert_eq!(
        stage_bytes(&accounting, ReadStage::TransferValidation),
        AUDIO.len() as u64
    );
    assert_eq!(
        stage_bytes(&accounting, ReadStage::DirectoryFinal),
        AUDIO.len() as u64
    );
    assert_eq!(stage_bytes(&accounting, ReadStage::RecoveryReread), 0);
    assert_eq!(stage_bytes(&accounting, ReadStage::WatchProjection), 0);
    assert_eq!(stage_bytes(&accounting, ReadStage::ScanHash), 0);
    assert_eq!(stage_bytes(&accounting, ReadStage::EvidenceInvalidation), 0);

    let projected = f.db.by_path(f.root, &path).unwrap().unwrap();
    assert_eq!(projected.id(), SongId::from_uuid(SONG));
    assert_eq!(projected.blake3_hash(), Some(digest_hex.as_str()));
    assert_eq!(projected.availability(), SongAvailability::Missing);
    let evidence = f
        .registry
        .trusted_files()
        .lookup(f.root, &path)
        .expect("directory final verification records evidence");
    assert_eq!(evidence.digest(), digest);
    assert_eq!(evidence.path(), &path);

    accounting.reset();
    let trace = MediaTrace::default();
    let (watcher, _deps) = f.watcher(&trace);
    let outcome = watcher
        .handle_event(f.event(TARGET, FileEventKind::Created))
        .unwrap();
    assert_eq!(
        outcome,
        EventOutcome::Applied {
            song: SongId::from_uuid(SONG),
            created: false,
        }
    );
    all_local_stages_zero(&accounting);
    assert!(trace.probe_calls().is_empty());
    assert!(trace.metadata_calls().is_empty());
    let projected = f.db.by_path(f.root, &path).unwrap().unwrap();
    assert_eq!(projected.availability(), SongAvailability::Available);
    assert_eq!(projected.blake3_hash(), Some(digest_hex.as_str()));

    // A repeated event must not re-read or re-probe either.
    let outcome = watcher
        .handle_event(f.event(TARGET, FileEventKind::Modified))
        .unwrap();
    assert_eq!(outcome, EventOutcome::Ignored);
    all_local_stages_zero(&accounting);
    assert!(trace.probe_calls().is_empty());
    assert!(trace.metadata_calls().is_empty());
    assert!(f.registry.trusted_files().lookup(f.root, &path).is_some());
}

#[test]
fn recovery_reread_and_transfer_validation_are_accounted_separately() {
    let f = Fixture::new();
    f.interrupt();
    let accounting = f.registry.accounting();
    assert_eq!(
        stage_bytes(&accounting, ReadStage::TransferValidation),
        PREFIX as u64
    );
    assert_eq!(stage_bytes(&accounting, ReadStage::RecoveryReread), 0);
    assert_eq!(stage_bytes(&accounting, ReadStage::DirectoryFinal), 0);

    accounting.reset();
    f.run(&Remote(|offset| {
        assert_eq!(offset, PREFIX);
        Ok(stream(&AUDIO[offset..]))
    }))
    .unwrap();
    assert_eq!(
        stage_bytes(&accounting, ReadStage::RecoveryReread),
        PREFIX as u64
    );
    assert_eq!(
        stage_bytes(&accounting, ReadStage::TransferValidation),
        (AUDIO.len() - PREFIX) as u64
    );
    assert_eq!(
        stage_bytes(&accounting, ReadStage::DirectoryFinal),
        AUDIO.len() as u64
    );
    assert_eq!(stage_bytes(&accounting, ReadStage::WatchProjection), 0);
    assert_eq!(stage_bytes(&accounting, ReadStage::ScanHash), 0);
    assert_eq!(fs::read(f.path(TARGET)).unwrap(), AUDIO);
}

#[test]
fn trusted_rename_moves_evidence_without_rereading_audio() {
    let f = Fixture::new();
    f.run(&full()).unwrap();
    let old = Fixture::media_path(TARGET);
    let moved = "media/moved.wav";
    let new = Fixture::media_path(moved);
    let trace = MediaTrace::default();
    let (watcher, _deps) = f.watcher(&trace);
    let accounting = f.registry.accounting();
    accounting.reset();
    assert_eq!(
        watcher
            .handle_event(f.event(TARGET, FileEventKind::Created))
            .unwrap(),
        EventOutcome::Applied {
            song: SongId::from_uuid(SONG),
            created: false,
        }
    );
    accounting.reset();
    trace.clear();

    fs::rename(f.path(TARGET), f.path(moved)).unwrap();
    let outcome = watcher
        .handle_event(f.event(moved, FileEventKind::Renamed { from: old.clone() }))
        .unwrap();
    assert_eq!(
        outcome,
        EventOutcome::Applied {
            song: SongId::from_uuid(SONG),
            created: false,
        }
    );
    all_local_stages_zero(&accounting);
    assert!(trace.probe_calls().is_empty());
    assert!(trace.metadata_calls().is_empty());
    let store = f.registry.trusted_files();
    assert!(store.lookup(f.root, &old).is_none());
    let evidence = store.lookup(f.root, &new).expect("evidence moved");
    assert_eq!(evidence.digest(), Digest::of(AUDIO));
    assert_eq!(evidence.path(), &new);
    let song = f.db.by_path(f.root, &new).unwrap().unwrap();
    assert_eq!(song.id(), SongId::from_uuid(SONG));
    assert_eq!(song.path(), &new);
    assert_eq!(song.availability(), SongAvailability::Available);
    assert!(f.db.by_path(f.root, &old).unwrap().is_none());

    let modified = watcher
        .handle_event(f.event(moved, FileEventKind::Modified))
        .unwrap();
    assert_eq!(modified, EventOutcome::Ignored);
    all_local_stages_zero(&accounting);
    assert!(trace.probe_calls().is_empty());
    assert!(trace.metadata_calls().is_empty());
}

#[test]
fn same_path_replacement_invalidates_old_evidence_and_rechecks_bytes() {
    for in_place in [true, false] {
        let f = Fixture::new();
        f.run(&full()).unwrap();
        let path = Fixture::media_path(TARGET);
        let old_digest = Digest::of(AUDIO);
        let old_evidence = f
            .registry
            .trusted_files()
            .lookup(f.root, &path)
            .expect("initial evidence");
        let trace = MediaTrace::default();
        let (watcher, _deps) = f.watcher(&trace);
        let accounting = f.registry.accounting();
        assert_eq!(
            watcher
                .handle_event(f.event(TARGET, FileEventKind::Created))
                .unwrap(),
            EventOutcome::Applied {
                song: SongId::from_uuid(SONG),
                created: false,
            }
        );
        accounting.reset();
        trace.clear();

        let replacement = replaced_audio();
        let new_digest = Digest::of(&replacement);
        let new_digest_hex = new_digest.to_string();
        assert_ne!(new_digest, old_digest);
        write_replacement(&f, in_place, &replacement);
        let adapter = RootConstrainedFileSystem::new(f.registry.clone());
        let new_stamp = adapter.file_stamp(f.root, &path).unwrap();
        assert_ne!(new_stamp, old_evidence.stamp());
        assert!(!old_evidence.matches(f.root, &path, new_stamp));

        let outcome = watcher
            .handle_event(f.event(TARGET, FileEventKind::Modified))
            .unwrap();
        assert_eq!(
            outcome,
            EventOutcome::Applied {
                song: SongId::from_uuid(SONG),
                created: false,
            }
        );
        assert!(
            stage_bytes(&accounting, ReadStage::EvidenceInvalidation) >= AUDIO.len() as u64,
            "in_place={in_place}: stale evidence must force a re-read"
        );
        assert!(
            stage_bytes(&accounting, ReadStage::EvidenceInvalidation) <= 2 * AUDIO.len() as u64
        );
        assert_eq!(
            stage_bytes(&accounting, ReadStage::DirectoryFinal),
            AUDIO.len() as u64
        );
        assert_eq!(stage_bytes(&accounting, ReadStage::WatchProjection), 0);
        assert_eq!(stage_bytes(&accounting, ReadStage::ScanHash), 0);
        assert_eq!(trace.probe_calls(), vec![TARGET.to_owned()]);
        assert_eq!(trace.metadata_calls(), vec![TARGET.to_owned()]);

        let evidence = f
            .registry
            .trusted_files()
            .lookup(f.root, &path)
            .expect("replacement evidence");
        assert_eq!(evidence.digest(), new_digest);
        assert!(evidence.stamp().same_file(new_stamp));
        assert_eq!(
            f.registry
                .trusted_files()
                .check(f.root, &path, Some(&new_stamp)),
            EvidenceState::Trusted(evidence)
        );
        let song = f.db.by_path(f.root, &path).unwrap().unwrap();
        assert_eq!(song.blake3_hash(), Some(new_digest_hex.as_str()));
        assert_eq!(song.availability(), SongAvailability::Available);

        accounting.reset();
        trace.clear();
        let follow = watcher
            .handle_event(f.event(TARGET, FileEventKind::Modified))
            .unwrap();
        assert_eq!(follow, EventOutcome::Ignored);
        all_local_stages_zero(&accounting);
        assert!(trace.probe_calls().is_empty());
        assert!(trace.metadata_calls().is_empty());
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn affected_file_only_is_rechecked_when_evidence_is_stale_or_missing() {
    let f = Fixture::new();
    f.run(&full()).unwrap();
    let target = Fixture::media_path(TARGET);
    let other = Fixture::media_path(OTHER);
    fs::write(f.path(OTHER), OTHER_AUDIO).unwrap();
    let trace = MediaTrace::default();
    let deps = f.scan_deps(&trace);
    let accounting = f.registry.accounting();
    accounting.reset();
    let supervisor = ScanSupervisor::new();
    let summary = StartScan::new(&deps, &supervisor).run(f.root).unwrap();
    assert!(!summary.cancelled);
    assert!(
        stage_bytes(&accounting, ReadStage::ScanHash) >= OTHER_AUDIO.len() as u64,
        "the new file must be hashed"
    );
    assert!(
        stage_bytes(&accounting, ReadStage::ScanHash) <= 2 * OTHER_AUDIO.len() as u64,
        "the trusted file must not be hashed again"
    );
    assert_eq!(
        stage_bytes(&accounting, ReadStage::DirectoryFinal),
        OTHER_AUDIO.len() as u64
    );
    assert_eq!(stage_bytes(&accounting, ReadStage::WatchProjection), 0);
    assert_eq!(stage_bytes(&accounting, ReadStage::EvidenceInvalidation), 0);
    assert_eq!(trace.probe_calls(), vec![OTHER.to_owned()]);
    assert_eq!(trace.metadata_calls(), vec![OTHER.to_owned()]);
    assert_eq!(
        f.registry
            .trusted_files()
            .lookup(f.root, &target)
            .unwrap()
            .digest(),
        Digest::of(AUDIO)
    );
    assert_eq!(
        f.registry
            .trusted_files()
            .lookup(f.root, &other)
            .unwrap()
            .digest(),
        Digest::of(OTHER_AUDIO)
    );
    let other_song = f.db.by_path(f.root, &other).unwrap().unwrap();
    assert_eq!(other_song.availability(), SongAvailability::Available);
    assert_eq!(
        other_song.blake3_hash(),
        Some(Digest::of(OTHER_AUDIO).to_string().as_str())
    );

    // Replace only the first file: only that file is re-verified.
    let (watcher, _scan_deps) = f.watcher(&trace);
    accounting.reset();
    trace.clear();
    let replacement = replaced_audio();
    let new_digest = Digest::of(&replacement);
    write_replacement(&f, false, &replacement);
    let outcome = watcher
        .handle_event(f.event(TARGET, FileEventKind::Modified))
        .unwrap();
    assert_eq!(
        outcome,
        EventOutcome::Applied {
            song: SongId::from_uuid(SONG),
            created: false,
        }
    );
    assert!(stage_bytes(&accounting, ReadStage::EvidenceInvalidation) >= AUDIO.len() as u64);
    assert!(
        stage_bytes(&accounting, ReadStage::EvidenceInvalidation) <= 2 * AUDIO.len() as u64,
        "the unaffected file must not be re-read"
    );
    assert_eq!(
        stage_bytes(&accounting, ReadStage::DirectoryFinal),
        AUDIO.len() as u64
    );
    assert_eq!(stage_bytes(&accounting, ReadStage::ScanHash), 0);
    assert_eq!(stage_bytes(&accounting, ReadStage::WatchProjection), 0);
    assert_eq!(trace.probe_calls(), vec![TARGET.to_owned()]);
    assert_eq!(trace.metadata_calls(), vec![TARGET.to_owned()]);
    assert_eq!(
        f.registry
            .trusted_files()
            .lookup(f.root, &other)
            .unwrap()
            .digest(),
        Digest::of(OTHER_AUDIO)
    );
    assert_eq!(
        f.registry
            .trusted_files()
            .lookup(f.root, &target)
            .unwrap()
            .digest(),
        new_digest
    );

    // Missing evidence for the second file rechecks only that file too.
    f.registry.trusted_files().invalidate(f.root, &other);
    accounting.reset();
    trace.clear();
    let outcome = watcher
        .handle_event(f.event(OTHER, FileEventKind::Modified))
        .unwrap();
    assert_eq!(outcome, EventOutcome::Ignored);
    assert_eq!(
        stage_bytes(&accounting, ReadStage::WatchProjection),
        OTHER_AUDIO.len() as u64
    );
    assert_eq!(stage_bytes(&accounting, ReadStage::DirectoryFinal), 0);
    assert_eq!(stage_bytes(&accounting, ReadStage::EvidenceInvalidation), 0);
    assert_eq!(stage_bytes(&accounting, ReadStage::ScanHash), 0);
    assert!(trace.probe_calls().is_empty());
    assert!(trace.metadata_calls().is_empty());
    assert_eq!(
        f.registry
            .trusted_files()
            .lookup(f.root, &other)
            .expect("watcher re-established evidence")
            .digest(),
        Digest::of(OTHER_AUDIO)
    );
    assert_eq!(
        f.registry
            .trusted_files()
            .lookup(f.root, &target)
            .unwrap()
            .digest(),
        new_digest
    );
}

#[test]
fn cleared_database_and_new_registry_rebuild_from_files_and_reestablish_evidence() {
    let f = Fixture::new();
    f.run(&full()).unwrap();
    let path = Fixture::media_path(TARGET);
    assert!(f.registry.trusted_files().lookup(f.root, &path).is_some());

    let registry = RootRegistry::new();
    registry.register(f.root, f.path(""));
    let db = Arc::new(SqliteDatabase::open(f.dir.path().join("db-rebuild")).unwrap());
    LibraryRepository::upsert(
        db.as_ref(),
        &LibraryRoot::new(f.root, f.path(""), true, true),
    )
    .unwrap();
    let control = RootControlPlane::new(registry.clone());
    let trace = MediaTrace::default();
    let deps = f.scan_deps_for(&registry, &db, control, &trace);
    assert!(registry.trusted_files().is_empty());
    let accounting = registry.accounting();
    let supervisor = ScanSupervisor::new();
    let summary = StartScan::new(&deps, &supervisor).run(f.root).unwrap();
    assert!(!summary.cancelled);
    assert!(stage_bytes(&accounting, ReadStage::ScanHash) >= AUDIO.len() as u64);
    assert!(stage_bytes(&accounting, ReadStage::ScanHash) <= 2 * AUDIO.len() as u64);
    // The directory record still matches, so no new commit is needed; the
    // rebuilt index is projected from the re-read file and verified stamp.
    assert!(stage_bytes(&accounting, ReadStage::DirectoryFinal) <= AUDIO.len() as u64);
    assert_eq!(stage_bytes(&accounting, ReadStage::WatchProjection), 0);
    assert_eq!(stage_bytes(&accounting, ReadStage::EvidenceInvalidation), 0);
    assert_eq!(trace.probe_calls(), vec![TARGET.to_owned()]);
    assert_eq!(trace.metadata_calls(), vec![TARGET.to_owned()]);
    let evidence = registry
        .trusted_files()
        .lookup(f.root, &path)
        .expect("evidence re-established from file verification");
    assert_eq!(evidence.digest(), Digest::of(AUDIO));
    let song = db.by_path(f.root, &path).unwrap().expect("song rebuilt");
    assert_eq!(song.availability(), SongAvailability::Available);
    assert_eq!(
        song.blake3_hash(),
        Some(Digest::of(AUDIO).to_string().as_str())
    );
}

#[test]
fn trusted_evidence_is_scoped_to_root_path_and_process_registry() {
    let mut f = Fixture::new();
    f.run(&full()).unwrap();
    let path = Fixture::media_path(TARGET);
    let other_path = Fixture::media_path(OTHER);
    let store = f.registry.trusted_files();
    assert!(store.lookup(f.root, &path).is_some());
    assert!(store.lookup(f.root, &other_path).is_none());

    // Another root with identical bytes and relative path has no evidence.
    let other_root = LibraryRootId::new();
    let other_dir = f.dir.path().join("library-other");
    fs::create_dir_all(other_dir.join("media")).unwrap();
    fs::write(other_dir.join(TARGET), AUDIO).unwrap();
    f.registry.register(other_root, other_dir);
    let adapter = RootConstrainedFileSystem::new(f.registry.clone());
    let other_stamp = adapter.file_stamp(other_root, &path).unwrap();
    assert!(matches!(
        store.check(other_root, &path, Some(&other_stamp)),
        EvidenceState::Missing
    ));
    assert!(store.lookup(other_root, &path).is_none());
    assert!(store.lookup(f.root, &path).is_some());

    // Rebinding the same root invalidates its process-local evidence; a fresh
    // process registry starts empty even though SQLite still holds the song.
    f.registry.register(f.root, f.path(""));
    assert!(store.lookup(f.root, &path).is_none());
    f.reopen();
    assert!(f.registry.trusted_files().is_empty());
    assert!(f.db.by_path(f.root, &path).unwrap().is_some());
}
