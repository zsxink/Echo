//! Local directory, manifest, SQLite projection and a shared in-memory root
//! for incremental import tests.
#![allow(dead_code, clippy::missing_panics_doc)]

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
    DeviceId, HybridLogicalClock, LibraryId, LibraryManifest, LibraryRelativePath, SongRecord,
};
use echo_core::domain::object_store::identity::Audio;
use echo_core::domain::object_store::journal::{Recovery, Scope};
use echo_core::domain::object_store::writer::Installation;
use echo_core::domain::object_store::{Digest, Head};
use echo_core::infrastructure::filesystem::{RootControlPlane, RootRegistry};
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_core::LibraryRootId;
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
        std::fs::create_dir(&path).unwrap();
        let db_path = dir.path().join("db.sqlite");
        let root = LibraryRootId::new();
        let local = LibraryId::from_uuid(Uuid::new_v4());
        let installation = Installation::load(root, local, Uuid::new_v4()).unwrap();
        let registry = RootRegistry::new();
        registry.register(root, &path);
        let control = RootControlPlane::new(registry);
        control
            .write_manifest(root, &LibraryManifest::new(local, "import-test"))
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
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, bytes).unwrap();
        let record = SongRecord {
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
        };
        self.commit(
            ChangeOrigin::Import,
            vec![echo_core::domain::library::PortableRecord::Song(record)],
        );
        file
    }

    fn commit(&self, origin: ChangeOrigin, records: Vec<echo_core::domain::library::PortableRecord>) {
        let batch = LibraryBatch::new(
            Uuid::new_v4(),
            self.local,
            origin,
            records
                .into_iter()
                .map(|record| {
                    echo_core::domain::library::PortableRecordEnvelope::new(record, None).unwrap()
                })
                .collect(),
        );
        self.control
            .durability()
            .unwrap()
            .commit(self.root, &batch)
            .unwrap();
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
    store: &'a dyn VersionStore,
    claims: &'a dyn ClaimStore,
    upload: &'a echo_core::application::object_store::claims::UploadClaims<'a>,
    publisher: &'a Publisher<'a>,
    writer_may_delete_claims: bool,
) -> Import<'a> {
    Import {
        journal: device.journal(),
        store,
        claims,
        upload,
        publisher,
        writer_may_delete_claims,
    }
}
