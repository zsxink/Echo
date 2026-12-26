//! A real local directory (manifest, durable journal, SQL projection) bound to
//! the shared S3 root from the upload-claims harness. Remote reads and writes
//! still go through the signed loopback client; only process loss is simulated.
#![allow(dead_code)]

use crate::harness::Fixture;
use echo_core::application::object_store::identity::Evidence;
use echo_core::application::object_store::incremental::{Import, ImportItem};
use echo_core::application::object_store::publication::Publisher;
use echo_core::application::object_store::recovery::Journal;
use echo_core::application::ports::object_store::claims::ClaimStore;
use echo_core::application::ports::object_store::VersionStore;
use echo_core::application::ports::{ControlPlanePort, DeviceIdProvider, LibraryRepository};
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::ids::Revision;
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::{
    DeviceId, HybridLogicalClock, LibraryId, LibraryManifest, LibraryRelativePath,
    PlaylistItemRecord, PlaylistRecord, PortableRecord, PortableRecordEnvelope, SongRecord,
};
use echo_core::domain::object_store::identity::Audio;
use echo_core::domain::object_store::journal::{Recovery, Scope};
use echo_core::domain::object_store::writer::Installation;
use echo_core::domain::object_store::{Digest, Head};
use echo_core::infrastructure::filesystem::{RootControlPlane, RootRegistry};
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_core::LibraryRootId;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

pub struct Device {
    dir: Arc<tempfile::TempDir>,
    path: PathBuf,
    db_path: PathBuf,
    pub root: LibraryRootId,
    pub local: LibraryId,
    pub writer_id: Uuid,
    pub scope: Scope,
    pub control: RootControlPlane,
    pub db: SqliteDatabase,
    pub installation: Installation,
}

impl Device {
    pub fn new(head: &Head, writer_id: Uuid) -> Self {
        let dir = Arc::new(tempfile::tempdir().unwrap());
        let path = dir.path().join("library");
        fs::create_dir(&path).unwrap();
        let db_path = dir.path().join("db.sqlite");
        let root = LibraryRootId::new();
        let local = LibraryId::from_uuid(Uuid::new_v4());
        let secret = Uuid::new_v4();
        let installation = Installation::load(root, local, secret).unwrap();
        let registry = RootRegistry::new();
        registry.register(root, &path);
        let control = RootControlPlane::new(registry);
        control
            .write_manifest(root, &LibraryManifest::new(local, "concurrent-import"))
            .unwrap();
        let db = SqliteDatabase::open(&db_path).unwrap();
        LibraryRepository::upsert(&db, &LibraryRoot::new(root, path.clone(), true, true)).unwrap();
        let state = Recovery::new(local, installation.start(writer_id, head).unwrap());
        let device = Self {
            dir,
            path,
            db_path,
            root,
            local,
            writer_id,
            scope: state.scope,
            control,
            db,
            installation,
        };
        let batch = LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::Recovery, vec![]);
        device.journal().commit(None, &state, batch).unwrap();
        device
    }

    /// Drop the live control plane and projection and rebuild them from the
    /// same local directory, as after an abrupt process exit.
    pub fn restart(self) -> Self {
        let dir = self.dir.clone();
        let path = self.path.clone();
        let db_path = self.db_path.clone();
        let root = self.root;
        let local = self.local;
        let writer_id = self.writer_id;
        let scope = self.scope;
        let installation = self.installation;
        drop(self);
        let registry = RootRegistry::new();
        registry.register(root, &path);
        let control = RootControlPlane::new(registry);
        let db = SqliteDatabase::open(&db_path).unwrap();
        Self {
            dir,
            path,
            db_path,
            root,
            local,
            writer_id,
            scope,
            control,
            db,
            installation,
        }
    }

    pub fn journal(&self) -> Journal<'_> {
        Journal {
            control: &self.control,
            projection: &self.db,
            root: self.root,
            scope: self.scope,
            installation: self.installation,
        }
    }

    pub fn publisher<'a>(&'a self, store: &'a dyn VersionStore) -> Publisher<'a> {
        Publisher {
            store,
            writer_id: self.writer_id,
            installation: self.installation,
        }
    }

    pub fn device_id(&self) -> DeviceId {
        self.db.current_device_id()
    }

    pub fn add_song(&self, id: Uuid, name: &str, bytes: &[u8]) -> PathBuf {
        let relative = format!("media/{name}");
        let file = self.path.join(&relative);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, bytes).unwrap();
        self.commit(
            ChangeOrigin::Import,
            vec![PortableRecord::Song(SongRecord {
                song_uuid: id,
                revision: Revision::INITIAL,
                updated_by_device_id: self.db.current_device_id(),
                hlc: HybridLogicalClock::new(1, 0),
                media_path: LibraryRelativePath::new(&relative).unwrap(),
                content_hash: Digest::of(bytes).to_string(),
                added_at: 1,
                title: None,
                artist: None,
                album: None,
            })],
        );
        file
    }

    pub fn add_playlist(&self, id: Uuid, name: &str) {
        self.commit(
            ChangeOrigin::LocalEdit,
            vec![PortableRecord::Playlist(PlaylistRecord {
                playlist_uuid: id,
                revision: Revision::INITIAL,
                updated_by_device_id: self.db.current_device_id(),
                hlc: HybridLogicalClock::new(1, 0),
                display_name: name.into(),
                created_at: Some(1),
                cover_asset: None,
            })],
        );
    }

    pub fn add_member(&self, id: Uuid, playlist: Uuid, song: Uuid, position: u64) {
        self.commit(
            ChangeOrigin::LocalEdit,
            vec![PortableRecord::PlaylistItem(PlaylistItemRecord {
                item_uuid: id,
                revision: Revision::INITIAL,
                updated_by_device_id: self.db.current_device_id(),
                hlc: HybridLogicalClock::new(1, 0),
                playlist_uuid: playlist,
                song_uuid: song,
                position,
                added_at: Some(1),
            })],
        );
    }

    pub fn commit(&self, origin: ChangeOrigin, records: Vec<PortableRecord>) {
        let batch = LibraryBatch::new(
            Uuid::new_v4(),
            self.local,
            origin,
            records
                .into_iter()
                .map(|record| PortableRecordEnvelope::new(record, None).unwrap())
                .collect(),
        );
        self.control
            .durability()
            .unwrap()
            .commit(self.root, &batch)
            .unwrap();
    }

    pub fn media_path(&self, name: &str) -> PathBuf {
        self.path.join("media").join(name)
    }
}

pub fn item(local: Uuid) -> ImportItem {
    ImportItem {
        local,
        mime: "audio/flac".into(),
    }
}

pub fn evidence(entries: &[(Uuid, &[u8])]) -> Evidence {
    Evidence {
        verified: entries
            .iter()
            .map(|&(local, bytes)| {
                (
                    local,
                    Audio {
                        digest: Digest::of(bytes),
                        byte_len: bytes.len() as u64,
                    },
                )
            })
            .collect(),
        ..Evidence::default()
    }
}

pub fn import<'a>(
    device: &'a Device,
    fixture: &'a Fixture,
    claims: &'a dyn ClaimStore,
    upload: &'a echo_core::application::object_store::claims::UploadClaims<'a>,
    publisher: &'a Publisher<'a>,
) -> Import<'a> {
    Import {
        journal: device.journal(),
        store: &fixture.writer,
        claims,
        upload,
        publisher,
        writer_may_delete_claims: fixture.capabilities.writer_may_delete_claims,
    }
}

pub fn catalog_resources(fixture: &Fixture) -> Vec<(Digest, Vec<Uuid>, u64)> {
    use echo_core::application::object_store::Catalog;
    use echo_core::domain::object_store::{Record, ResourceKind};
    let catalog = Catalog::load(&fixture.writer).unwrap();
    let mut resources: Vec<_> = catalog
        .records()
        .filter_map(|record| match record {
            Record::Resource { resource } if resource.kind == ResourceKind::Audio => {
                Some((resource.digest, resource.songs.clone(), resource.byte_len))
            }
            _ => None,
        })
        .collect();
    resources.sort_by_key(|(digest, _, _)| *digest);
    resources
}

pub fn catalog_songs(fixture: &Fixture) -> Vec<Uuid> {
    use echo_core::application::object_store::Catalog;
    use echo_core::domain::object_store::Record;
    let catalog = Catalog::load(&fixture.writer).unwrap();
    let mut songs: Vec<_> = catalog
        .records()
        .filter_map(|record| match record {
            Record::Song { song_id, .. } => Some(*song_id),
            _ => None,
        })
        .collect();
    songs.sort_unstable();
    songs
}

pub fn catalog_playlists(fixture: &Fixture) -> Vec<Uuid> {
    use echo_core::application::object_store::Catalog;
    use echo_core::domain::object_store::Record;
    let catalog = Catalog::load(&fixture.writer).unwrap();
    let mut playlists: Vec<_> = catalog
        .records()
        .filter_map(|record| match record {
            Record::Playlist { playlist_id, .. } => Some(*playlist_id),
            _ => None,
        })
        .collect();
    playlists.sort_unstable();
    playlists
}

pub fn catalog_members(fixture: &Fixture) -> Vec<(Uuid, Uuid, Uuid, u64)> {
    use echo_core::application::object_store::Catalog;
    use echo_core::domain::object_store::Record;
    let catalog = Catalog::load(&fixture.writer).unwrap();
    let mut members: Vec<_> = catalog
        .records()
        .filter_map(|record| match record {
            Record::Member {
                member_id,
                playlist_id,
                song_id,
                append_key,
                ..
            } => Some((*member_id, *playlist_id, *song_id, *append_key)),
            _ => None,
        })
        .collect();
    members.sort_unstable();
    members
}

pub fn catalog_head(fixture: &Fixture) -> Head {
    use echo_core::application::object_store::Catalog;
    Catalog::load(&fixture.writer)
        .unwrap()
        .snapshot()
        .head
        .clone()
}

pub fn local_records(device: &Device) -> Vec<PortableRecord> {
    let replay = device
        .control
        .durability()
        .unwrap()
        .recover(device.root)
        .unwrap();
    replay
        .checkpoint
        .iter()
        .flat_map(|checkpoint| &checkpoint.records)
        .chain(
            replay
                .commits
                .iter()
                .flat_map(|commit| &commit.batch.records),
        )
        .map(|envelope| envelope.record().clone())
        .collect()
}

pub fn publish_remote(
    fixture: &Fixture,
    writer_id: Uuid,
    changes: Vec<echo_core::application::object_store::Change>,
) {
    use echo_core::application::object_store::Catalog;
    use echo_core::domain::object_store::{Outcome, Receipt};
    let mut catalog = Catalog::load(&fixture.writer).unwrap();
    let mut next = catalog.snapshot().head.next().unwrap();
    let batch_id = next
        .receipts
        .iter()
        .find(|receipt| receipt.writer_id == writer_id)
        .map_or(1, |receipt| receipt.batch_id + 1);
    next.receipts
        .retain(|receipt| receipt.writer_id != writer_id);
    next.receipts.push(Receipt {
        writer_id,
        batch_id,
        result_version: next.version,
        result: Outcome::Applied,
        intent_hash: Digest::of(&next.version.to_be_bytes()),
    });
    let plan = catalog.prepare(&fixture.writer, next, changes).unwrap();
    plan.publish(&mut catalog, &fixture.writer).unwrap();
}

pub fn blob_keys(fixture: &Fixture) -> Vec<String> {
    let mut keys = fixture.server.keys();
    keys.retain(|key| key.starts_with("blobs/"));
    keys.sort_unstable();
    keys
}

pub fn claim_keys(fixture: &Fixture) -> Vec<String> {
    let mut keys = fixture.server.keys();
    keys.retain(|key| key.starts_with("claims/"));
    keys.sort_unstable();
    keys
}
