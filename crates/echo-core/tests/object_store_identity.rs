//! T01. All identity decisions are made against published pages, a real
//! directory and the current registration of that directory in SQLite.
#[path = "support/object_store.rs"]
mod memory;
use echo_core::application::object_store::{
    identity::{Choice, Decision, Evidence, IdentityPreview},
    recovery::Journal,
    Catalog, Change, ObjectKey,
};
use echo_core::application::ports::object_store::{Condition, VersionStore};
use echo_core::application::ports::{ControlPlanePort, DeviceIdProvider, LibraryRepository};
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::ids::Revision;
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::{
    HybridLogicalClock, LibraryId, LibraryManifest, LibraryRelativePath, PlaylistRecord,
    PortableRecord, PortableRecordEnvelope, SongRecord,
};
use echo_core::domain::object_store::identity::{Audio, Direction, Status};
use echo_core::domain::object_store::journal::{Body, Fact, Recovery, Scope};
use echo_core::domain::object_store::{
    Digest, Head, Kind, Mode, Outcome, Receipt, Record, Resource, ResourceKind,
};
use echo_core::infrastructure::filesystem::{RootControlPlane, RootRegistry};
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_core::{LibraryRootId, RelativeMediaPath};
use memory::MemoryStore;
use uuid::Uuid;

const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);
const W: Uuid = Uuid::from_u128(3);
const G1: Uuid = Uuid::from_u128(4);
const G2: Uuid = Uuid::from_u128(5);
const OTHER: Uuid = Uuid::from_u128(6);

fn audio() -> Audio {
    Audio {
        digest: Digest::of(b"music"),
        byte_len: 5,
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    root: LibraryRootId,
    control: RootControlPlane,
    db: SqliteDatabase,
    scope: Scope,
    store: MemoryStore,
    catalog: Catalog,
    evidence: Evidence,
}
impl Fixture {
    fn new(ids: &[Uuid]) -> Self {
        let (f, state) = Self::unbound(ids, &Head::initial(Uuid::new_v4(), A), B);
        let mut batch = f.batch();
        batch.records = ids.iter().map(|id| f.song(*id)).collect();
        f.journal().commit(None, &state, batch).unwrap();
        f
    }
    fn unbound(ids: &[Uuid], head: &Head, writer: Uuid) -> (Self, Recovery) {
        let dir = tempfile::tempdir().unwrap();
        let root = LibraryRootId::new();
        let path = dir.path().join("local");
        std::fs::create_dir(&path).unwrap();
        let registry = RootRegistry::new();
        registry.register(root, &path);
        let control = RootControlPlane::new(registry);
        let local = LibraryId::from_uuid(Uuid::new_v4());
        control
            .write_manifest(root, &LibraryManifest::new(local, "test"))
            .unwrap();
        let db = SqliteDatabase::open(dir.path().join("db")).unwrap();
        LibraryRepository::upsert(&db, &LibraryRoot::new(root, path, true, true)).unwrap();

        let store = MemoryStore::default();
        store.publish(Condition::Create, head).unwrap();
        let catalog = Catalog::load(&store).unwrap();
        let state = Recovery::new(
            local,
            crate::memory::installation(root, local)
                .start(writer, head)
                .unwrap(),
        );
        let evidence = Evidence {
            verified: ids.iter().map(|id| (*id, audio())).collect(),
            ..Evidence::default()
        };
        let f = Self {
            dir,
            root,
            control,
            db,
            scope: state.scope,
            store,
            catalog,
            evidence,
        };
        (f, state)
    }
    fn song(&self, id: Uuid) -> PortableRecordEnvelope {
        PortableRecordEnvelope::new(
            PortableRecord::Song(SongRecord {
                song_uuid: id,
                revision: Revision::INITIAL,
                updated_by_device_id: self.db.current_device_id(),
                hlc: HybridLogicalClock::new(1, 0),
                media_path: LibraryRelativePath::new(&format!("media/{id}.flac")).unwrap(),
                content_hash: audio().digest.to_string(),
                added_at: 1,
                title: None,
                artist: None,
                album: None,
            }),
            None,
        )
        .unwrap()
    }
    fn journal(&self) -> Journal<'_> {
        Journal {
            installation: crate::memory::installation(self.root, self.scope.local),
            control: &self.control,
            projection: &self.db,
            root: self.root,
            scope: self.scope,
        }
    }
    fn batch(&self) -> LibraryBatch {
        LibraryBatch::new(
            Uuid::new_v4(),
            self.scope.local,
            ChangeOrigin::Remote,
            vec![],
        )
    }
    fn preview(&self) -> IdentityPreview {
        self.journal()
            .preview_identities(&self.catalog, &self.evidence)
            .unwrap()
    }
    fn confirm(&self, p: &IdentityPreview, c: &[Choice]) -> bool {
        self.journal()
            .confirm_identities(&self.store, p, &self.evidence, c, self.batch())
            .is_ok()
    }
    fn publish(&mut self, ids: &[Uuid], deleted: &[Uuid], complete: bool) {
        let mut head = self.catalog.snapshot().head.next().unwrap();
        if complete {
            head.mode = Mode::Normal;
            head.initial_publish.complete = true;
        }
        head.receipts = vec![Receipt {
            writer_id: A,
            batch_id: head.version - 1,
            intent_hash: Digest::of(&head.version.to_le_bytes()),
            result: Outcome::Applied,
            result_version: head.version,
        }];
        let mut changes = vec![];
        for &id in ids {
            changes.push(Change::from(Record::Song {
                song_id: id,
                audio: audio().digest,
                path: RelativeMediaPath::new(&format!("{id}.flac")).unwrap(),
                added_at: 1,
                title: None,
                artist: None,
                album: None,
                lyrics: None,
                cover: None,
            }));
        }
        if !ids.is_empty() {
            changes.push(Change::from(Record::Resource {
                resource: Resource {
                    digest: audio().digest,
                    byte_len: 5,
                    resource_space_id: head.resource_space_id,
                    kind: ResourceKind::Audio,
                    mime: "audio/flac".into(),
                    songs: ids.to_vec(),
                },
            }));
        } else if self
            .catalog
            .get(ObjectKey::resource(audio().digest))
            .is_some()
        {
            changes.push(Change::Remove(ObjectKey::resource(audio().digest)));
        }
        for &id in deleted {
            if self.catalog.get(ObjectKey::uuid(Kind::Song, id)).is_some() {
                changes.push(Change::Remove(ObjectKey::uuid(Kind::Song, id)));
            }
            changes.push(Change::from(Record::Tombstone {
                target: Kind::Song,
                object_id: id,
                writer_id: A,
                deleted_version: head.version,
            }));
        }
        self.catalog
            .prepare(&self.store, head, changes)
            .unwrap()
            .publish(&mut self.catalog, &self.store)
            .unwrap();
    }
    fn edit_playlist(&self) {
        let mut batch = self.batch();
        batch.origin = ChangeOrigin::LocalEdit;
        batch.records.push(
            PortableRecordEnvelope::new(
                PortableRecord::Playlist(PlaylistRecord {
                    playlist_uuid: OTHER,
                    revision: Revision::INITIAL,
                    updated_by_device_id: self.db.current_device_id(),
                    hlc: HybridLogicalClock::new(2, 0),
                    display_name: "offline".into(),
                    created_at: None,
                    cover_asset: None,
                }),
                None,
            )
            .unwrap(),
        );
        self.control
            .durability()
            .unwrap()
            .commit(self.root, &batch)
            .unwrap();
    }
}
const fn member(song_id: Uuid) -> Record {
    Record::Member {
        member_id: OTHER,
        playlist_id: A,
        song_id,
        append_key: 42,
        writer_id: B,
        added_at: Some(999),
    }
}

#[test]
fn t01_partial_unique_match_cannot_attach_and_the_second_batch_makes_it_ambiguous() {
    let mut f = Fixture::new(&[W]);
    f.publish(&[G1], &[], false);
    let early = f.preview();
    assert_eq!(early.candidates(W), [G1]);
    assert_eq!(early.decision(W), Decision::AwaitCompletion);
    assert!(!f.confirm(&early, &[Choice::Accept(W)]));
    assert!(!f.confirm(
        &early,
        &[Choice::Select {
            local: W,
            shared: G1
        }]
    ));
    assert!(!f.confirm(
        &early,
        &[Choice::Propose {
            local: W,
            shared: W
        }]
    ));
    f.edit_playlist();
    f.publish(&[G1, G2], &[], true);
    let p = f.preview();
    assert_eq!(p.candidates(W), [G1, G2]);
    assert_eq!(p.decision(W), Decision::Review);
    assert!(!f.confirm(&p, &[Choice::Accept(W)]));
    let map = f.journal().identities().unwrap();
    assert!(map.translate(Direction::Outbound, &member(W)).is_err());
    assert!(map
        .translate(
            Direction::Inbound,
            &Record::Favorite {
                song_id: G1,
                liked: true
            }
        )
        .is_err());
    assert_eq!(f.journal().recover().unwrap().unwrap().candidates.len(), 1);
    assert!(f.confirm(
        &p,
        &[Choice::Select {
            local: W,
            shared: G2
        }]
    ));
    assert_eq!(
        f.journal()
            .identities()
            .unwrap()
            .by_local(W)
            .unwrap()
            .shared,
        G2
    );
    assert!(f
        .store
        .0
        .lock()
        .unwrap()
        .objects
        .keys()
        .all(|k| !k.starts_with("blobs/")));
}

#[test]
fn unique_only_after_completion_and_both_local_and_remote_changes_expire_preview() {
    let mut f = Fixture::new(&[W]);
    f.publish(&[G1], &[], false);
    f.publish(&[G1], &[], true);
    let p = f.preview();
    assert_eq!(p.decision(W), Decision::Unique(G1));
    assert!(f.journal().identities().unwrap().by_local(W).is_none());
    f.edit_playlist();
    assert!(!f.confirm(&p, &[Choice::Accept(W)]));
    let p = f.preview();
    f.publish(&[G1], &[W], true);
    assert!(!f.confirm(&p, &[Choice::Accept(W)]));
    assert_eq!(f.preview().decision(W), Decision::Review);
}

#[test]
fn accepted_identity_round_trips_members_and_favorites_after_projection_loss() {
    let mut f = Fixture::new(&[W]);
    f.publish(&[G1], &[], true);
    let p = f.preview();
    assert!(f.confirm(&p, &[Choice::Accept(W)]));
    let map = f.journal().identities().unwrap();
    assert_eq!(
        f.db.object_store_identities(f.root, f.scope).unwrap(),
        Some(map.clone())
    );
    assert_eq!(
        map.translate(Direction::Outbound, &member(W)).unwrap(),
        member(G1)
    );
    assert_eq!(
        map.translate(Direction::Inbound, &member(G1)).unwrap(),
        member(W)
    );
    let incoming = Record::Favorite {
        song_id: G1,
        liked: true,
    };
    assert_eq!(
        map.translate(Direction::Inbound, &incoming).unwrap(),
        Record::Favorite {
            song_id: W,
            liked: true
        }
    );
    assert!(map.translate(Direction::Inbound, &member(W)).is_err());
    let fresh = SqliteDatabase::open(f.dir.path().join("rebuilt")).unwrap();
    LibraryRepository::upsert(
        &fresh,
        &LibraryRoot::new(f.root, f.dir.path().join("local"), true, true),
    )
    .unwrap();
    let registry = RootRegistry::new();
    registry.register(f.root, f.dir.path().join("local"));
    let control = RootControlPlane::new(registry);
    let journal = Journal {
        projection: &fresh,
        control: &control,
        ..f.journal()
    };
    journal.recover().unwrap();
    assert_eq!(
        fresh.object_store_identities(f.root, f.scope).unwrap(),
        Some(map.clone())
    );
    assert_eq!(journal.identities().unwrap(), map);
    assert!(fresh
        .object_store_identities(LibraryRootId::new(), f.scope)
        .unwrap()
        .is_none());
}

#[path = "support/object_store_identity.rs"]
mod durability;

#[path = "support/object_store_artists.rs"]
mod artists;

#[path = "support/object_store_presentation.rs"]
mod presentation;

#[path = "support/object_store_presentation_tests.rs"]
mod presentation_tests;
