//! Real directory and SQL checkpoint, simulated remote object revisions.
use super::memory::MemoryStore;
use super::{Digest, Incremental, Record, Uuid, VersionStore, A, B, LIST, LOCAL, SONG};
use echo_core::application::object_store::{
    identity::{Choice, Evidence},
    incremental::Incoming,
    recovery::Journal,
    Catalog, Change,
};
use echo_core::application::ports::object_store::Condition;
use echo_core::application::ports::{ControlPlanePort, DeviceIdProvider, LibraryRepository};
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::ids::Revision;
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::{
    HybridLogicalClock, LibraryId, LibraryManifest, LibraryRelativePath, PlaylistItemRecord,
    PlaylistRecord, PortableAssetReference, PortableRecord, PortableRecordEnvelope, SongRecord,
};
use echo_core::domain::object_store::identity::{Audio, IdentityMap};
use echo_core::domain::object_store::journal::{Recovery, Scope};
use echo_core::domain::object_store::{
    Head, MaintenancePurpose, Mode, Outcome, Receipt, Resource, ResourceKind,
};
use echo_core::infrastructure::filesystem::{RootControlPlane, RootRegistry};
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_core::{error::Error, LibraryRootId, RelativeMediaPath};
use std::collections::BTreeSet;

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub control: RootControlPlane,
    pub root: LibraryRootId,
    pub scope: Scope,
    pub db: SqliteDatabase,
    pub store: MemoryStore,
    pub remote: Catalog,
}

pub fn list(name: &str) -> Record {
    Record::Playlist {
        playlist_id: LIST,
        name: name.into(),
        created_at: Some(1),
        cover: None,
    }
}
pub fn member(position: u64) -> Record {
    Record::Member {
        member_id: (7..)
            .map(Uuid::from_u128)
            .filter(|id| {
                Digest::of(id.as_bytes()).slot() == Digest::of(Uuid::from_u128(7).as_bytes()).slot()
            })
            .nth(usize::try_from(position - 1).unwrap())
            .unwrap(),
        playlist_id: LIST,
        song_id: SONG,
        append_key: position,
        writer_id: B,
        added_at: Some(10),
    }
}
pub fn song(audio: Digest, path: &str, lyrics: Option<Digest>) -> Record {
    Record::Song {
        song_id: SONG,
        audio,
        path: RelativeMediaPath::new(path).unwrap(),
        added_at: 1,
        title: None,
        artist: None,
        album: None,
        lyrics,
        cover: None,
    }
}
pub fn resource(space: Uuid, digest: Digest, kind: ResourceKind) -> Record {
    let audio = kind == ResourceKind::Audio;
    Record::Resource {
        resource: Resource {
            digest,
            resource_space_id: space,
            byte_len: 5,
            kind,
            mime: if audio {
                "audio/flac".into()
            } else {
                "text/plain".into()
            },
            songs: if audio { vec![SONG] } else { vec![] },
        },
    }
}

impl Fixture {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library");
        std::fs::create_dir(&path).unwrap();
        let root = LibraryRootId::new();
        let registry = RootRegistry::new();
        registry.register(root, &path);
        let control = RootControlPlane::new(registry);
        let local = LibraryId::from_uuid(Uuid::new_v4());
        control
            .write_manifest(root, &LibraryManifest::new(local, "library"))
            .unwrap();
        let db = SqliteDatabase::open(dir.path().join("db")).unwrap();
        LibraryRepository::upsert(&db, &LibraryRoot::new(root, path, true, true)).unwrap();
        let mut head = Head::initial(Uuid::new_v4(), B);
        head.version = 99;
        head.mode = Mode::Normal;
        head.initial_publish.complete = true;
        let store = MemoryStore::default();
        store.publish(Condition::Create, &head).unwrap();
        let remote = Catalog::load(&store).unwrap();
        let state = Recovery::new(
            local,
            super::memory::installation(root, local)
                .start(A, &head)
                .unwrap(),
        );
        let mut f = Self {
            dir,
            root,
            control,
            db,
            store,
            remote,
            scope: state.scope,
        };
        let audio = Digest::of(b"audio");
        f.publish(
            vec![
                song(audio, "song.flac", None),
                resource(head.resource_space_id, audio, ResourceKind::Audio),
                list("before"),
                member(1),
            ]
            .into_iter()
            .map(Change::from)
            .collect(),
        );
        let initial = f.batch(vec![f.portable_song(audio, "song.flac")]);
        f.journal().commit(None, &state, initial).unwrap();
        let mut evidence = Evidence::default();
        evidence.verified.insert(
            LOCAL,
            Audio {
                digest: audio,
                byte_len: 5,
            },
        );
        let preview = f
            .journal()
            .preview_identities(&f.remote, &evidence)
            .unwrap();
        f.journal()
            .confirm_identities(
                &f.store,
                &preview,
                &evidence,
                &[Choice::Accept(LOCAL)],
                f.batch(vec![]),
            )
            .unwrap();
        f
    }
    pub fn reopen(&mut self) {
        let path = self.dir.path().join("library");
        let registry = RootRegistry::new();
        registry.register(self.root, &path);
        self.control = RootControlPlane::new(registry);
        self.db = SqliteDatabase::open(self.dir.path().join(Uuid::new_v4().to_string())).unwrap();
        LibraryRepository::upsert(&self.db, &LibraryRoot::new(self.root, path, true, true))
            .unwrap();
    }
    pub fn journal(&self) -> Journal<'_> {
        Journal {
            installation: super::memory::installation(self.root, self.scope.local),
            control: &self.control,
            projection: &self.db,
            root: self.root,
            scope: self.scope,
        }
    }
    /// Simulate a completed maintenance exit rotating the resource space while
    /// published catalog records keep their original space.
    #[allow(dead_code)]
    pub fn rotate_resource_space(&mut self) {
        let snapshot = self.store.head(None).unwrap().unwrap();
        let entered = snapshot
            .head
            .enter_maintenance(Uuid::new_v4(), MaintenancePurpose::Cleanup)
            .unwrap();
        let token = self
            .store
            .publish(Condition::Match(&snapshot.token), &entered)
            .unwrap();
        let exited = entered.exit_maintenance().unwrap();
        self.store
            .publish(Condition::Match(&token), &exited)
            .unwrap();
        self.remote = Catalog::load(&self.store).unwrap();
    }
    pub fn publish(&mut self, changes: Vec<Change>) {
        let mut next = self.remote.snapshot().head.next().unwrap();
        let batch_id = next
            .receipts
            .iter()
            .find(|r| r.writer_id == B)
            .map_or(1, |r| r.batch_id + 1);
        next.receipts.retain(|r| r.writer_id != B);
        next.receipts.push(Receipt {
            writer_id: B,
            batch_id,
            result_version: next.version,
            result: Outcome::Applied,
            intent_hash: Digest::of(&next.version.to_be_bytes()),
        });
        let plan = self.remote.prepare(&self.store, next, changes).unwrap();
        let old = plan.retired().to_vec();
        plan.publish(&mut self.remote, &self.store).unwrap();
        let mut state = self.store.0.lock().unwrap();
        for page in old {
            state.objects.remove(&page.key);
        }
    }
    pub fn portable_song(&self, audio: Digest, path: &str) -> PortableRecord {
        PortableRecord::Song(SongRecord {
            song_uuid: LOCAL,
            revision: Revision::INITIAL,
            updated_by_device_id: self.db.current_device_id(),
            hlc: HybridLogicalClock::new(1, 0),
            media_path: LibraryRelativePath::new(&format!("media/{path}")).unwrap(),
            content_hash: audio.to_string(),
            added_at: 1,
            title: None,
            artist: None,
            album: None,
        })
    }
    pub fn playlist(&self, name: &str) -> PortableRecord {
        PortableRecord::Playlist(PlaylistRecord {
            playlist_uuid: LIST,
            revision: Revision::INITIAL,
            updated_by_device_id: self.db.current_device_id(),
            hlc: HybridLogicalClock::new(1, 0),
            display_name: name.into(),
            created_at: Some(1),
            cover_asset: None,
        })
    }
    pub fn batch(&self, records: Vec<PortableRecord>) -> LibraryBatch {
        LibraryBatch::new(
            Uuid::new_v4(),
            self.scope.local,
            ChangeOrigin::Remote,
            records
                .into_iter()
                .map(|r| PortableRecordEnvelope::new(r, None).unwrap())
                .collect(),
        )
    }
    pub fn receive(
        &self,
        incoming: &Incoming,
        map: &IdentityMap,
    ) -> Result<Option<LibraryBatch>, Error> {
        let mut records = vec![];
        for r in incoming.local_records(map)? {
            match r {
                Record::Playlist {
                    playlist_id,
                    name,
                    created_at,
                    cover,
                } => {
                    let PortableRecord::Playlist(mut playlist) = self.playlist(&name) else {
                        unreachable!()
                    };
                    playlist.playlist_uuid = playlist_id;
                    playlist.created_at = created_at;
                    playlist.cover_asset = cover.map(|digest| PortableAssetReference {
                        content_hash: digest.to_string(),
                        byte_len: 5,
                        mime: "image/png".into(),
                    });
                    records.push(PortableRecord::Playlist(playlist));
                }
                Record::Song {
                    song_id,
                    audio,
                    path,
                    ..
                } => {
                    let PortableRecord::Song(mut song) =
                        self.portable_song(audio, path.normalized())
                    else {
                        unreachable!()
                    };
                    song.song_uuid = song_id;
                    records.push(PortableRecord::Song(song));
                }
                Record::Member {
                    member_id,
                    playlist_id,
                    song_id,
                    append_key,
                    added_at,
                    ..
                } => {
                    records.push(PortableRecord::PlaylistItem(PlaylistItemRecord {
                        item_uuid: member_id,
                        revision: Revision::INITIAL,
                        updated_by_device_id: self.db.current_device_id(),
                        hlc: HybridLogicalClock::new(1, 0),
                        playlist_uuid: playlist_id,
                        song_uuid: song_id,
                        position: append_key,
                        added_at,
                    }));
                }
                Record::Resource { .. } => (),
                _ => panic!("unexpected receiver value"),
            }
        }
        Ok(Some(self.batch(records)))
    }
    pub fn apply(&self, pass: &mut Incremental) -> BTreeSet<Digest> {
        let mut originals = BTreeSet::new();
        while pass
            .apply_next(&self.journal(), |group, map| {
                originals.extend(&group.originals);
                self.receive(group, map)
            })
            .unwrap()
        {}
        originals
    }
    pub fn initial(&self) -> Incremental {
        let mut pass = Incremental::open(&self.journal(), &self.store).unwrap();
        assert_eq!(
            self.apply(&mut pass),
            BTreeSet::from([Digest::of(b"audio")])
        );
        assert_eq!(pass.state().ranges.len(), 4);
        assert!(pass.finish(&self.journal(), &self.store, true).unwrap());
        assert_eq!(pass.state().frontier.complete, Some(100));
        pass
    }
    pub fn io(&self) -> (usize, usize, usize) {
        let state = self.store.0.lock().unwrap();
        (state.head_reads, state.page_reads, state.page_writes)
    }
}
