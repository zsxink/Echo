//! T04 exercises real markers, directory reopening and an independent SQLite
//! file. Only the remote conditional store is deterministic.
#[path = "support/object_store.rs"]
mod memory;
use echo_core::application::object_store::publication::{Goal, Progress, Publisher};
use echo_core::application::object_store::{recovery::Journal, Catalog};
use echo_core::application::ports::object_store::{Condition, StoreError, VersionStore};
use echo_core::application::ports::{ControlPlanePort, DeviceIdProvider, LibraryRepository};
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::ids::Revision;
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::{
    HybridLogicalClock, LibraryId, LibraryManifest, LibraryRelativePath, PlaylistRecord,
    PortableRecord, PortableRecordEnvelope, SongRecord, CURRENT_FORMAT_VERSION,
    OBJECT_STORE_VERSION,
};
use echo_core::domain::object_store::journal::{Applied, Frontier, LocalKey, Recovery, Scope};
use echo_core::domain::object_store::writer::{Intent, WriterState};
use echo_core::domain::object_store::{
    Digest, Head, Kind, Maintenance, MaintenancePurpose, Mode, Outcome, PageRange, PageRef, Record,
};
use echo_core::infrastructure::filesystem::{RootControlPlane, RootRegistry};
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_core::{error::Error, LibraryRootId};
use memory::MemoryStore;
use uuid::Uuid;

const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);
const LIST: Uuid = Uuid::from_u128(3);

struct Fixture {
    dir: tempfile::TempDir,
    control: RootControlPlane,
    root: LibraryRootId,
    scope: Scope,
    head: Head,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = LibraryRootId::new();
        let path = dir.path().join("library");
        std::fs::create_dir(&path).unwrap();
        let registry = RootRegistry::new();
        registry.register(root, &path);
        let control = RootControlPlane::new(registry);
        let local = LibraryId::from_uuid(Uuid::new_v4());
        control
            .write_manifest(root, &LibraryManifest::new(local, "test"))
            .unwrap();
        let mut head = Head::initial(Uuid::new_v4(), A);
        head.mode = Mode::Normal;
        head.initial_publish.complete = true;
        let scope = Scope::new(
            local,
            &crate::memory::installation(root, local)
                .start(A, &head)
                .unwrap(),
        );
        Self {
            dir,
            control,
            root,
            scope,
            head,
        }
    }
    fn reopen(&mut self) {
        let registry = RootRegistry::new();
        registry.register(self.root, self.dir.path().join("library"));
        self.control = RootControlPlane::new(registry);
    }
    fn db(&self, name: &str) -> SqliteDatabase {
        let db = SqliteDatabase::open(self.dir.path().join(name)).unwrap();
        LibraryRepository::upsert(
            &db,
            &LibraryRoot::new(self.root, self.dir.path().join("library"), true, true),
        )
        .unwrap();
        db
    }
    fn journal<'a>(&'a self, db: &'a SqliteDatabase) -> Journal<'a> {
        Journal {
            installation: crate::memory::installation(self.root, self.scope.local),
            control: &self.control,
            projection: db,
            root: self.root,
            scope: self.scope,
        }
    }
    fn batch(&self, origin: ChangeOrigin, records: Vec<PortableRecord>) -> LibraryBatch {
        LibraryBatch::new(
            Uuid::new_v4(),
            self.scope.local,
            origin,
            records
                .into_iter()
                .map(|r| PortableRecordEnvelope::new(r, None).unwrap())
                .collect(),
        )
    }
    fn checkpoint(&self) -> LibraryBatch {
        self.batch(ChangeOrigin::Recovery, vec![])
    }
    fn state(&self) -> Recovery {
        Recovery::new(
            self.scope.local,
            crate::memory::installation(self.root, self.scope.local)
                .start(A, &self.head)
                .unwrap(),
        )
    }
    fn bind(&self, db: &SqliteDatabase) -> Recovery {
        let state = self.state();
        self.journal(db)
            .commit(None, &state, self.checkpoint())
            .unwrap();
        state
    }
}
fn list(id: Uuid, name: &str) -> Record {
    Record::Playlist {
        playlist_id: id,
        name: name.into(),
        created_at: None,
        cover: None,
    }
}
fn edit(id: Uuid, name: &str) -> Intent {
    Intent {
        operation_id: Uuid::new_v4(),
        base: None,
        local: list(id, name),
    }
}
fn playlist(db: &SqliteDatabase, name: &str) -> PortableRecord {
    PortableRecord::Playlist(PlaylistRecord {
        playlist_uuid: LIST,
        revision: Revision::INITIAL,
        updated_by_device_id: db.current_device_id(),
        hlc: HybridLogicalClock::new(1, 0),
        display_name: name.into(),
        created_at: None,
        cover_asset: None,
    })
}

#[test]
fn offline_edits_keep_first_baseline_and_only_move_the_candidate_receipt() {
    let mut f = Fixture::new();
    let db = f.db("db");
    let base = playlist(&db, "first");
    let key = LocalKey::of(&base);
    let durable = f.control.durability().unwrap();
    let seed = f.batch(ChangeOrigin::LocalEdit, vec![base.clone()]);
    durable.commit(f.root, &seed).unwrap();
    assert_eq!(
        f.control
            .read_manifest(f.root)
            .unwrap()
            .unwrap()
            .format_version,
        CURRENT_FORMAT_VERSION
    );
    let stale = f.bind(&db);
    assert_eq!(
        f.control
            .read_manifest(f.root)
            .unwrap()
            .unwrap()
            .format_version,
        OBJECT_STORE_VERSION
    );
    let first = f.batch(ChangeOrigin::LocalEdit, vec![playlist(&db, "second")]);
    let last = f.batch(ChangeOrigin::LocalEdit, vec![playlist(&db, "third")]);
    for (request, changes) in [(&first, 2), (&last, 1)] {
        let saved = durable.commit(f.root, request).unwrap();
        assert_eq!(
            durable.commit(f.root, request).unwrap().library_commit_seq,
            saved.library_commit_seq
        );
        let receipt = durable
            .read_operation(f.root, request.operation_id)
            .unwrap()
            .unwrap();
        assert_eq!(receipt.batch.state.len(), changes);
        assert_eq!(receipt.batch.records, request.records);
    }
    assert!(f
        .journal(&db)
        .commit(Some(&stale), &stale, f.checkpoint())
        .is_err());
    drop(db);
    f.reopen();
    let fresh = f.db("fresh");
    let journal = f.journal(&fresh);
    let current = journal.recover().unwrap().unwrap();
    assert_eq!(current.baselines[&key], base);
    assert_eq!(
        journal.candidate(key, last.operation_id).unwrap(),
        *last.records[0].record()
    );
    assert!(journal.candidate(key, seed.operation_id).is_err());
    assert!(journal.candidate(key, Uuid::new_v4()).is_err());
    assert_eq!(current.candidates[&key], last.operation_id);
    assert_eq!(
        fresh
            .object_store_recovery(f.root, f.scope)
            .unwrap()
            .as_ref(),
        Some(&current)
    );
    let mut next = current.clone();
    let mut op = edit(LIST, "third");
    op.base = Some(list(LIST, "first"));
    assert!(next.admit(key, first.operation_id, op.clone()).is_err());
    next.admit(key, last.operation_id, op.clone()).unwrap();
    journal
        .commit(Some(&current), &next, f.checkpoint())
        .unwrap();
    let restored = journal.recover().unwrap().unwrap();
    assert!(restored.candidates.is_empty() && restored.baselines.is_empty());
    assert_eq!(restored.writer.pending(), &[op]);
    assert!(f
        .control
        .durability()
        .unwrap()
        .read_operation(f.root, first.operation_id)
        .unwrap()
        .is_some());
}

#[test]
fn inbound_and_scan_keep_a_single_applied_range_and_the_completed_head() {
    let f = Fixture::new();
    let db = f.db("db");
    let journal = f.journal(&db);
    let bound = f.bind(&db);
    let mut next = bound.clone();
    next.frontier = Frontier {
        observed: 4,
        observed_digest: Some(Digest::of(b"root")),
        complete: Some(4),
    };
    let first = Digest::of(b"song");
    let range = PageRange {
        first,
        last: first,
        page: PageRef::new(Uuid::new_v4(), Uuid::new_v4(), b"song"),
    };
    next.ranges
        .insert((Kind::Song, first), Applied { version: 4, range });
    let mut song = SongRecord {
        song_uuid: Uuid::new_v4(),
        revision: Revision::INITIAL,
        updated_by_device_id: db.current_device_id(),
        hlc: HybridLogicalClock::new(1, 0),
        media_path: LibraryRelativePath::new("media/test.flac").unwrap(),
        content_hash: Digest::of(b"file").to_string(),
        added_at: 1,
        title: None,
        artist: None,
        album: None,
    };
    journal
        .commit(
            Some(&bound),
            &next,
            f.batch(
                ChangeOrigin::Remote,
                vec![PortableRecord::Song(song.clone())],
            ),
        )
        .unwrap();
    song.hlc = HybridLogicalClock::new(99, 0);
    let scan = f.batch(ChangeOrigin::Scan, vec![PortableRecord::Song(song)]);
    f.control
        .durability()
        .unwrap()
        .commit(f.root, &scan)
        .unwrap();
    assert_eq!(journal.recover().unwrap().unwrap(), next);
    let fresh = f.db("fresh");
    assert_eq!(f.journal(&fresh).recover().unwrap().unwrap(), next);
    assert_eq!(
        fresh.object_store_recovery(f.root, f.scope).unwrap(),
        Some(next)
    );
}

#[test]
fn failed_projection_keeps_the_directory_operation_and_recovers_the_index() {
    let f = Fixture::new();
    let db = f.db("db");
    let sql = rusqlite::Connection::open(f.dir.path().join("db")).unwrap();
    sql.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON library_recovery_records BEGIN SELECT RAISE(ABORT,'simulated'); END;").unwrap();
    let batch = f.checkpoint();
    let id = batch.operation_id;
    let expected = f.state();
    let journal = f.journal(&db);
    assert!(matches!(
        journal.commit(None, &expected, batch),
        Err(Error::LibrarySavedPending { .. })
    ));
    assert!(f
        .control
        .durability()
        .unwrap()
        .read_operation(f.root, id)
        .unwrap()
        .is_some());
    assert_eq!(db.object_store_recovery(f.root, f.scope).unwrap(), None);
    sql.execute_batch("DROP TRIGGER fail").unwrap();
    assert_eq!(journal.recover().unwrap().unwrap(), expected);
    assert_eq!(
        db.object_store_recovery(f.root, f.scope).unwrap(),
        Some(expected)
    );
}

#[path = "support/object_store_recovery.rs"]
mod terminal;

#[test]
fn compressed_receipt_maintenance_never_removes_the_object_store_fence() {
    use echo_core::domain::library::OBJECT_STORE_COMPRESSED_VERSION;
    use echo_core::infrastructure::filesystem::control_plane::ReceiptMode;
    let f = Fixture::new();
    let db = f.db("db");
    f.control
        .maintain_receipts(f.root, ReceiptMode::Compress)
        .unwrap();
    let state = f.bind(&db);
    for (mode, version) in [
        (ReceiptMode::Preview, OBJECT_STORE_COMPRESSED_VERSION),
        (ReceiptMode::Restore, OBJECT_STORE_VERSION),
        (ReceiptMode::Compress, OBJECT_STORE_COMPRESSED_VERSION),
    ] {
        f.control.maintain_receipts(f.root, mode).unwrap();
        assert_eq!(
            f.control
                .read_manifest(f.root)
                .unwrap()
                .unwrap()
                .format_version,
            version
        );
        assert_eq!(f.journal(&db).recover().unwrap().unwrap(), state);
    }
}

#[test]
fn queue_order_is_independent_of_storage_order_and_a_real_change_still_conflicts() {
    let f = Fixture::new();
    let db = f.db("db");
    let journal = f.journal(&db);
    let mut current = f.bind(&db);
    let mut writer = current.writer.clone();
    writer.queue(edit(LIST, "one")).unwrap();
    writer.queue(edit(B, "two")).unwrap();
    journal.save_writer(&mut current, &writer).unwrap();
    let replayed = journal.recover().unwrap().unwrap();
    let mut reversed = replayed.writer.pending().to_vec();
    reversed.reverse();
    current.writer = WriterState::restore(replayed.writer.cursor(), reversed, None).unwrap();
    assert_ne!(current.writer, replayed.writer);
    assert!(current.changes(Some(&replayed)).unwrap().is_empty());
    writer.queue(edit(B, "three")).unwrap();
    journal.save_writer(&mut current, &writer).unwrap();
    assert!(journal
        .commit(Some(&replayed), &replayed, f.checkpoint())
        .is_err());
    assert_eq!(
        journal.recover().unwrap().unwrap().writer.pending().len(),
        2
    );
}

#[test]
fn migration_0035_rolls_back_retries_and_checks_the_stored_checksum() {
    let f = Fixture::new();
    let db = f.db("prior");
    f.bind(&db);
    drop(db);
    let path = f.dir.path().join("prior");
    let sql = rusqlite::Connection::open(&path).unwrap();
    sql.execute_batch(
        "DROP INDEX object_store_recovery;
        DELETE FROM schema_migrations WHERE version=35;
        CREATE TRIGGER fail_35 BEFORE INSERT ON schema_migrations WHEN NEW.version=35
        BEGIN SELECT RAISE(ABORT, 'test'); END;",
    )
    .unwrap();
    assert!(SqliteDatabase::open(&path).is_err());
    let indexes = || {
        sql.query_row("SELECT count(*) FROM sqlite_schema WHERE type='index' AND name='object_store_recovery'",[],|r| r.get::<_,i64>(0)).unwrap()
    };
    assert_eq!(indexes(), 0);
    sql.execute_batch("DROP TRIGGER fail_35").unwrap();
    let db = SqliteDatabase::open(&path).unwrap();
    assert_eq!(indexes(), 1);
    assert_eq!(
        db.object_store_recovery(f.root, f.scope).unwrap(),
        Some(f.state())
    );
    drop(db);
    sql.execute_batch("UPDATE schema_migrations SET checksum='wrong' WHERE version=35")
        .unwrap();
    assert!(SqliteDatabase::open(&path).is_err());
}

#[path = "support/object_store_playlists.rs"]
mod playlists;

#[path = "support/object_store_installation.rs"]
mod installation;
