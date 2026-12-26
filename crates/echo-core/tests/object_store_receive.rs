//! T05 / T06: real marked staging, native publication, redo journal and SQL.
//! Only remote reads, a full device and process loss are simulated.
#![cfg(any(
    windows,
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android"
))]
#[path = "object_store_receive/evidence.rs"]
mod evidence;
#[path = "support/object_store.rs"]
mod memory;

use echo_core::application::object_store::{
    receive::{Error, Receiver},
    recovery::Journal,
};
use echo_core::application::ports::object_store::{
    download::{DownloadFiles, DownloadIntent, DownloadSlot, Prefix},
    ContentStore, ContentStream, Start, StoreError, StoreResult,
};
use echo_core::application::ports::{ControlPlanePort, DeviceIdProvider, LibraryRepository};
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::ids::Revision;
use echo_core::domain::library::durability::{
    ChangeOrigin, CommitOutcome, DurableResource, ExpectedRecord, LibraryBatch,
};
use echo_core::domain::library::{
    HybridLogicalClock, LibraryId, LibraryManifest, LibraryRelativePath, PortableRecord,
    PortableRecordEnvelope, PortableSerialize, RecordKind, SongRecord,
};
use echo_core::domain::object_store::{
    journal::{Recovery, Scope},
    Digest, Head, Mode, Resource, ResourceKind,
};
use echo_core::infrastructure::filesystem::{RootControlPlane, RootRegistry, MARKER_FILE_NAME};
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_core::{error::Error as Local, LibraryRootId};
use std::{
    fs,
    io::{self, Cursor, Read, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

const AUDIO: &[u8] = include_bytes!("../../../fixtures/audio/tone-short.wav");
const SONG: Uuid = Uuid::from_u128(42);
const TARGET: &str = "media/new.wav";
const OLD: &str = "media/old.wav";
const PREFIX: usize = 2711;

struct Fixture {
    dir: tempfile::TempDir,
    registry: RootRegistry,
    control: RootControlPlane,
    root: LibraryRootId,
    scope: Scope,
    db: Arc<SqliteDatabase>,
    resource: Resource,
    batch: LibraryBatch,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = LibraryRootId::new();
        let path = dir.path().join("library");
        fs::create_dir(&path).unwrap();
        let registry = RootRegistry::new();
        registry.register(root, &path);
        let control = RootControlPlane::new(registry.clone());
        let local = LibraryId::from_uuid(Uuid::new_v4());
        control
            .write_manifest(root, &LibraryManifest::new(local, "test"))
            .unwrap();
        let db = Arc::new(SqliteDatabase::open(dir.path().join("db")).unwrap());
        db.configure_library_control(Arc::new(control.clone()));
        LibraryRepository::upsert(db.as_ref(), &LibraryRoot::new(root, path, true, true)).unwrap();
        let mut head = Head::initial(Uuid::new_v4(), Uuid::new_v4());
        head.mode = Mode::Normal;
        head.initial_publish.complete = true;
        let state = Recovery::new(
            local,
            memory::installation(root, local)
                .start(Uuid::new_v4(), &head)
                .unwrap(),
        );
        let resource = Resource {
            digest: Digest::of(AUDIO),
            byte_len: AUDIO.len() as u64,
            resource_space_id: head.resource_space_id,
            kind: ResourceKind::Audio,
            mime: "audio/wav".into(),
            songs: vec![SONG],
        };
        let mut f = Self {
            dir,
            registry,
            control,
            root,
            scope: state.scope,
            db,
            resource,
            batch: LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::Remote, vec![]),
        };
        f.journal()
            .commit(
                None,
                &state,
                LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::Recovery, vec![]),
            )
            .unwrap();
        f.batch.records.push(f.song(TARGET, AUDIO));
        f.batch.expected.push(ExpectedRecord {
            kind: RecordKind::Song,
            object_uuid: SONG,
            content_hash: None,
        });
        f.batch.resources.push(DurableResource {
            relative_path: TARGET.into(),
            content_hash: f.resource.digest.to_string(),
            byte_length: f.resource.byte_len,
        });
        f
    }
    fn journal(&self) -> Journal<'_> {
        Journal {
            control: &self.control,
            projection: self.db.as_ref(),
            root: self.root,
            scope: self.scope,
            installation: memory::installation(self.root, self.scope.local),
        }
    }
    fn song(&self, path: &str, bytes: &[u8]) -> PortableRecordEnvelope {
        PortableRecordEnvelope::new(
            PortableRecord::Song(SongRecord {
                song_uuid: SONG,
                revision: Revision::INITIAL,
                updated_by_device_id: self.db.current_device_id(),
                hlc: HybridLogicalClock::new(1, 0),
                media_path: LibraryRelativePath::new(path).unwrap(),
                content_hash: Digest::of(bytes).to_string(),
                added_at: 1,
                title: None,
                artist: None,
                album: None,
            }),
            None,
        )
        .unwrap()
    }
    fn reopen(&mut self) {
        let registry = RootRegistry::new();
        registry.register(self.root, self.path(""));
        self.control = RootControlPlane::new(registry.clone());
        self.db
            .configure_library_control(Arc::new(self.control.clone()));
        self.registry = registry;
    }
    fn path(&self, path: &str) -> PathBuf {
        self.dir.path().join("library").join(path)
    }
    fn slot(&self) -> PathBuf {
        self.path("echo/tmp")
            .join(self.batch.operation_id.to_string())
    }
    fn run(&self, store: &dyn ContentStore) -> Result<CommitOutcome, Error> {
        self.with_files(store, &self.control)
    }
    fn with_files(
        &self,
        store: &dyn ContentStore,
        files: &dyn DownloadFiles,
    ) -> Result<CommitOutcome, Error> {
        Receiver {
            journal: &self.journal(),
            libraries: self.db.as_ref(),
            files,
            store,
        }
        .receive(&self.resource, &self.batch)
    }
    fn edit(&self, after: PortableRecordEnvelope, origin: ChangeOrigin) {
        let batch = LibraryBatch::new(Uuid::new_v4(), self.scope.local, origin, vec![after]);
        self.control
            .durability()
            .unwrap()
            .commit(self.root, &batch)
            .unwrap();
    }
    fn with_original(&mut self) {
        fs::create_dir_all(self.path("media")).unwrap();
        fs::write(self.path(OLD), b"original").unwrap();
        let prior = self.song(OLD, b"original");
        self.batch.expected[0].content_hash = Some(prior.content_hash().unwrap());
        self.edit(prior, ChangeOrigin::Remote);
    }
    fn pending(&self) {
        assert!(self
            .control
            .durability()
            .unwrap()
            .read_operation(self.root, self.batch.operation_id)
            .unwrap()
            .is_none());
    }
    fn interrupt(&self) {
        assert!(matches!(
            self.run(&Remote(|_| Ok(stream(&AUDIO[..PREFIX])))),
            Err(Error::Store(StoreError::Unavailable))
        ));
        assert_eq!(
            fs::read(self.slot().join("download.part")).unwrap(),
            &AUDIO[..PREFIX]
        );
        self.pending();
    }
}

struct Remote<F>(F);
impl<F: Fn(usize) -> StoreResult<ContentStream> + Send + Sync> ContentStore for Remote<F> {
    fn open(&self, _: &Resource, start: Start<'_>) -> StoreResult<ContentStream> {
        let offset = match start {
            Start::Beginning => 0,
            Start::Resume { offset, token } => {
                assert_eq!(token, "v1");
                usize::try_from(offset).unwrap()
            }
        };
        (self.0)(offset)
    }
    fn create(&self, _: &Resource, _: &mut dyn Read) -> StoreResult<String> {
        panic!("no upload")
    }
}
struct Bounded(Cursor<Vec<u8>>);
impl Read for Bounded {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        assert!(buf.len() <= 65536);
        self.0.read(buf)
    }
}
fn stream(bytes: &[u8]) -> ContentStream {
    ContentStream {
        reader: Box::new(Bounded(Cursor::new(bytes.to_vec()))),
        token: "v1".into(),
    }
}
fn full() -> impl ContentStore {
    Remote(|offset: usize| Ok(stream(&AUDIO[offset..])))
}
fn offline() -> impl ContentStore {
    Remote(|_| panic!("unexpected remote read"))
}

#[test]
fn only_the_verified_flushed_prefix_survives_restart() {
    let mut f = Fixture::new();
    f.interrupt();
    let part = f.slot().join("download.part");
    fs::OpenOptions::new()
        .append(true)
        .open(&part)
        .unwrap()
        .write_all(b"unticketed")
        .unwrap();
    f.reopen();
    let outcome = f
        .run(&Remote(|offset: usize| {
            assert_eq!(offset, PREFIX);
            Ok(stream(&AUDIO[offset..]))
        }))
        .unwrap();
    assert_eq!(fs::read(f.path(TARGET)).unwrap(), AUDIO);
    assert!(!f.slot().exists());
    assert_eq!(f.run(&offline()).unwrap(), outcome);
    assert!(f
        .journal()
        .recover()
        .unwrap()
        .unwrap()
        .candidates
        .is_empty());
    // Loss after cleanup's unlink but before rmdir. No authority to delete
    // any later occupant. The saved business result still wins.
    fs::create_dir(f.slot()).unwrap();
    fs::write(f.slot().join("foreign"), b"mine").unwrap();
    assert_eq!(f.run(&offline()).unwrap(), outcome);
    assert_eq!(fs::read(f.slot().join("foreign")).unwrap(), b"mine");
}

#[test]
fn changed_ranges_restart_once_and_never_mix_versions() {
    for reason in [Some(StoreError::Changed), Some(StoreError::Invalid), None] {
        let f = Fixture::new();
        f.interrupt();
        let calls = Mutex::new(vec![]);
        f.run(&Remote(|offset: usize| {
            calls.lock().unwrap().push(offset);
            if offset == 0 {
                return Ok(stream(AUDIO));
            }
            if let Some(error) = reason {
                return Err(error);
            }
            let mut reply = stream(b"untrusted");
            reply.token = "v2".into();
            Ok(reply)
        }))
        .unwrap();
        assert_eq!(*calls.lock().unwrap(), [PREFIX, 0]);
        assert_eq!(fs::read(f.path(TARGET)).unwrap(), AUDIO);
    }
}

#[test]
fn prefix_corruption_restarts_only_the_owned_file_and_denial_preserves_it() {
    let f = Fixture::new();
    f.interrupt();
    let part = f.slot().join("download.part");
    assert!(matches!(
        f.run(&Remote(|_| Err(StoreError::Denied))),
        Err(Error::Store(StoreError::Denied))
    ));
    assert_eq!(fs::read(&part).unwrap(), &AUDIO[..PREFIX]);
    fs::write(&part, vec![0; PREFIX]).unwrap();
    f.run(&Remote(|offset| {
        assert_eq!(offset, 0);
        Ok(stream(AUDIO))
    }))
    .unwrap();
}

#[test]
fn wrong_digest_length_or_media_type_never_becomes_playable() {
    for case in 0..3 {
        let mut f = Fixture::new();
        let mut bytes = AUDIO.to_vec();
        match case {
            0 => bytes[10] ^= 1,
            1 => bytes.push(0),
            _ => f.resource.mime = "audio/flac".into(),
        }
        assert!(f.run(&Remote(|_| Ok(stream(&bytes)))).is_err());
        assert!(!f.path(TARGET).exists());
        f.pending();
    }
}

#[test]
fn t05_edit_unbind_and_root_switch_leave_verified_download_unapplied() {
    for case in 0..4 {
        let f = Fixture::new();
        let remote = Remote(|_| {
            match case {
                0 => f.edit(f.song(OLD, b"mine"), ChangeOrigin::LocalEdit),
                1 => {
                    let journal = f.journal();
                    journal
                        .suspend(&journal.recover().unwrap().unwrap())
                        .unwrap();
                }
                2 => LibraryRepository::deactivate(f.db.as_ref(), f.root).unwrap(),
                _ => {
                    let other = LibraryRootId::new();
                    let path = f.dir.path().join("other-library");
                    fs::create_dir(&path).unwrap();
                    LibraryRepository::upsert(
                        f.db.as_ref(),
                        &LibraryRoot::new(other, path, true, true),
                    )
                    .unwrap();
                }
            }
            Ok(stream(AUDIO))
        });
        assert!(f.run(&remote).is_err());
        assert_eq!(fs::read(f.slot().join("download.part")).unwrap(), AUDIO);
        assert!(!f.path(TARGET).exists());
        f.pending();
    }
}

#[test]
fn t05_old_original_is_preserved_and_same_bytes_replacement_is_a_conflict() {
    for replace in [false, true] {
        let mut f = Fixture::new();
        f.with_original();
        let result = f.run(&Remote(|_| {
            if replace {
                fs::rename(f.path(OLD), f.path("prior")).unwrap();
                fs::write(f.path(OLD), b"original").unwrap();
            }
            Ok(stream(AUDIO))
        }));
        assert_eq!(fs::read(f.path(OLD)).unwrap(), b"original");
        if replace {
            assert!(result.is_err());
            assert!(!f.path(TARGET).exists());
            f.pending();
        } else {
            result.unwrap();
            assert_eq!(fs::read(f.path(TARGET)).unwrap(), AUDIO);
        }
    }
}

#[test]
fn t06_target_race_never_clobbers_the_occupant() {
    let f = Fixture::new();
    assert!(f
        .run(&Remote(|_| {
            fs::write(f.path(TARGET), b"mine").unwrap();
            Ok(stream(AUDIO))
        }))
        .is_err());
    f.pending();
    assert_eq!(fs::read(f.path(TARGET)).unwrap(), b"mine");
    assert_eq!(fs::read(f.slot().join("download.part")).unwrap(), AUDIO);
}

#[cfg(unix)]
#[test]
fn t06_link_substitution_never_redirects_files() {
    for case in 1..=2 {
        let f = Fixture::new();
        let external = f.dir.path().join("outside");
        fs::create_dir(&external).unwrap();
        let result = f.run(&Remote(|_| {
            if case == 1 {
                fs::rename(f.path("media"), f.path("original-media")).unwrap();
                std::os::unix::fs::symlink(&external, f.path("media")).unwrap();
            } else {
                let part = f.slot().join("download.part");
                fs::rename(&part, f.slot().join("prior")).unwrap();
                std::os::unix::fs::symlink(external.join("foreign"), &part).unwrap();
            }
            Ok(stream(AUDIO))
        }));
        assert!(result.is_err());
        f.pending();
        assert_eq!(fs::read_dir(&external).unwrap().count(), 0);
    }
}

#[test]
fn foreign_staging_and_missing_or_wrong_expected_are_rejected_before_network() {
    let mut f = Fixture::new();
    let tmp = f.path("echo/tmp");
    fs::create_dir_all(&tmp).unwrap();
    fs::write(tmp.join(MARKER_FILE_NAME), b"foreign").unwrap();
    assert!(f.run(&offline()).is_err());
    assert!(!f.slot().exists());
    assert_eq!(fs::read(tmp.join(MARKER_FILE_NAME)).unwrap(), b"foreign");
    fs::remove_file(tmp.join(MARKER_FILE_NAME)).unwrap();
    fs::remove_dir(tmp).unwrap();
    f.batch.expected[0].kind = RecordKind::Playlist;
    assert!(f.run(&offline()).is_err());
    f.batch.expected.clear();
    assert!(f.run(&offline()).is_err());
    f.pending();
}

#[derive(Clone, Copy)]
enum Fault {
    Full,
    BeforeRename,
    AfterRename,
}
struct Inject<'a>(&'a RootControlPlane, Fault);
struct FaultySlot(Box<dyn DownloadSlot>, Fault);
impl DownloadFiles for Inject<'_> {
    fn stage(&self, intent: &DownloadIntent) -> Result<Box<dyn DownloadSlot>, Local> {
        Ok(Box::new(FaultySlot(self.0.stage(intent)?, self.1)))
    }
    fn complete(&self, _: LibraryRootId, _: Uuid, _: &str) -> Result<(), Local> {
        panic!("injected failure must retain the checkpoint")
    }
}
impl Write for FaultySlot {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.1 {
            Fault::Full => Err(io::ErrorKind::StorageFull.into()),
            Fault::BeforeRename | Fault::AfterRename => self.0.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
impl DownloadSlot for FaultySlot {
    fn restore(&mut self) -> Result<Option<Prefix>, Local> {
        self.0.restore()
    }
    fn restart(&mut self) -> Result<(), Local> {
        self.0.restart()
    }
    fn persist(&mut self, prefix: &Prefix) -> Result<(), Local> {
        self.0.persist(prefix)
    }
    fn publish(&mut self) -> Result<(), Local> {
        if matches!(self.1, Fault::BeforeRename) {
            return Err(Local::unavailable("test", "power loss before rename"));
        }
        self.0.publish()?;
        Err(Local::unavailable("test", "power loss after rename"))
    }
    fn verify(&self) -> Result<(), Local> {
        self.0.verify()
    }
}

#[test]
fn full_device_pauses_on_the_last_synced_prefix() {
    let mut f = Fixture::new();
    f.interrupt();
    assert!(matches!(
        f.with_files(&full(), &Inject(&f.control, Fault::Full)),
        Err(Error::Full)
    ));
    assert!(!f.path(TARGET).exists());
    f.pending();
    f.reopen();
    f.run(&Remote(|offset: usize| {
        assert_eq!(offset, PREFIX);
        Ok(stream(&AUDIO[offset..]))
    }))
    .unwrap();
}

#[test]
fn t06_rename_without_receipt_only_resumes_with_ownership_and_preconditions() {
    for case in 0..3 {
        let mut f = Fixture::new();
        assert!(f
            .with_files(&full(), &Inject(&f.control, Fault::AfterRename))
            .is_err());
        assert_eq!(fs::read(f.path(TARGET)).unwrap(), AUDIO);
        f.pending();
        f.reopen();
        match case {
            0 => {
                let outcome = f.run(&offline()).unwrap();
                assert_eq!(outcome.operation_id, f.batch.operation_id);
                assert_eq!(f.run(&offline()).unwrap(), outcome);
                assert!(!f.slot().exists());
                continue;
            }
            1 => {
                fs::rename(f.path(TARGET), f.path("renamed-away")).unwrap();
                fs::write(f.path(TARGET), AUDIO).unwrap();
            }
            _ => f.edit(f.song(OLD, b"mine"), ChangeOrigin::LocalEdit),
        }
        assert!(f.run(&offline()).is_err());
        assert_eq!(fs::read(f.path(TARGET)).unwrap(), AUDIO);
        f.pending();
    }
}

#[test]
fn t06_after_commit_projection_failure_replays_the_same_operation_without_reading_remote() {
    let mut f = Fixture::new();
    let sql = rusqlite::Connection::open(f.dir.path().join("db")).unwrap();
    sql.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON library_recovery_records BEGIN SELECT RAISE(ABORT,'simulated'); END;").unwrap();
    assert!(matches!(
        f.run(&full()),
        Err(Error::Local(Local::LibrarySavedPending { .. }))
    ));
    let id = f.batch.operation_id;
    let saved = f
        .control
        .durability()
        .unwrap()
        .read_operation(f.root, id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.batch, f.batch);
    sql.execute_batch("DROP TRIGGER fail").unwrap();
    f.reopen();
    let result = f.run(&offline()).unwrap();
    assert_eq!(result.library_commit_seq, saved.library_commit_seq);
    assert_eq!(
        f.control
            .durability()
            .unwrap()
            .persisted_head_sequence(f.root)
            .unwrap(),
        Some(result.library_commit_seq)
    );
    assert!(!f.slot().exists());
    assert!(f
        .journal()
        .recover()
        .unwrap()
        .unwrap()
        .candidates
        .is_empty());
    let mut impostor = f.batch.clone();
    impostor.records[0] = f.song("media/other.wav", AUDIO);
    impostor.resources[0].relative_path = "media/other.wav".into();
    f.batch = impostor;
    assert!(f.run(&offline()).is_err());
    assert!(!f.path("media/other.wav").exists());
}

#[test]
fn t05_unmaterialized_local_edit_also_blocks_rename() {
    let f = Fixture::new();
    let result = f.run(&Remote(|_| {
        let durable = f.control.durability().unwrap();
        let mut writer = durable.begin_write(f.root).unwrap().unwrap();
        let edit = LibraryBatch::new(
            Uuid::new_v4(),
            f.scope.local,
            ChangeOrigin::LocalEdit,
            vec![f.song(OLD, b"mine")],
        );
        writer.commit(&edit).unwrap();
        Ok(stream(AUDIO))
    }));
    assert!(result.is_err());
    assert!(!f.path(TARGET).exists());
    assert_eq!(fs::read(f.slot().join("download.part")).unwrap(), AUDIO);
    f.pending();
}

#[test]
fn foreign_slot_and_private_progress_cannot_be_adopted() {
    use echo_core::domain::object_store::journal::{Body, Fact};
    let mut f = Fixture::new();
    f.interrupt();
    let proof = f.slot().join("download.json");
    let original = fs::read(&proof).unwrap();
    f.batch
        .state
        .push(Fact::change(f.scope, Body::Binding { enabled: false }).unwrap());
    assert!(f.run(&offline()).is_err());
    f.batch.state.clear();
    f.batch.records[0] = f.song("media/other.wav", AUDIO);
    f.batch.resources[0].relative_path = "media/other.wav".into();
    assert!(f.run(&offline()).is_err());
    assert_eq!(fs::read(proof).unwrap(), original);
    assert_eq!(
        fs::read(f.slot().join("download.part")).unwrap(),
        &AUDIO[..PREFIX]
    );
    f.pending();
}

#[test]
fn repaired_resource_space_never_reuses_an_old_range() {
    let mut f = Fixture::new();
    f.interrupt();
    f.reopen();
    f.resource.resource_space_id = Uuid::new_v4();
    f.run(&Remote(|offset| {
        assert_eq!(offset, 0);
        Ok(stream(AUDIO))
    }))
    .unwrap();
    assert_eq!(fs::read(f.path(TARGET)).unwrap(), AUDIO);
    assert!(!f.slot().exists());
}

#[test]
fn t06_synced_download_recovers_before_rename_without_a_second_get() {
    let mut f = Fixture::new();
    assert!(f
        .with_files(&full(), &Inject(&f.control, Fault::BeforeRename))
        .is_err());
    f.pending();
    assert!(!f.path(TARGET).exists());
    assert_eq!(fs::read(f.slot().join("download.part")).unwrap(), AUDIO);
    f.reopen();
    f.run(&offline()).unwrap();
    assert_eq!(fs::read(f.path(TARGET)).unwrap(), AUDIO);
    assert!(!f.slot().exists());
}
