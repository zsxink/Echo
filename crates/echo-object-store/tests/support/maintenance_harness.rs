//! Shared setup for maintenance tests: verified writer and cleanup clients,
//! a normal published root, and helpers for publishing records and resources.
#[path = "maintenance_server.rs"]
pub mod server;

use echo_core::application::object_store::maintenance::{
    Cleanup, CleanupOptions, CleanupReport, CleanupSelection, MaintenanceError, Repair,
    RepairFailure, RepairReason, SpacePreview,
};
use echo_core::application::object_store::{Catalog, Change};
use echo_core::application::ports::object_store::{
    Condition, ContentStore, LocalOriginalSource, Snapshot, Start, StoreResult, VersionStore,
};
use echo_core::domain::library::LibraryRelativePath;
use echo_core::domain::object_store::{
    Digest, Document, Head, Mode, ObjectKey, Outcome, Receipt, Record, Resource, ResourceKind,
};
use echo_core::error::Error;
use echo_core::{LibraryRootId, RelativeMediaPath};
use echo_object_store::S3Client;
use server::{Server, BASE_EPOCH};
use std::fs::{self, File};
use std::io::Read;
use uuid::Uuid;

pub const NOW: u64 = BASE_EPOCH + 10_000;

pub struct Harness {
    pub server: Server,
    pub writer: S3Client,
    pub cleanup: S3Client,
    pub library_id: Uuid,
    pub writer_id: Uuid,
    pub catalog: Catalog,
    pub head: Head,
    batch: u64,
}

impl Harness {
    pub fn new() -> Self {
        let server = Server::new();
        let mut writer = server.client();
        let probe = writer.verify_conditions().unwrap();
        if let Some(key) = probe.residual {
            server.remove(&key);
        }
        let mut cleanup = server.cleanup();
        assert!(cleanup.verify_conditions().unwrap().residual.is_none());

        let library_id = Uuid::new_v4();
        let writer_id = Uuid::new_v4();
        let initial = Head::initial(library_id, writer_id);
        let token = writer.publish(Condition::Create, &initial).unwrap();
        let mut catalog = Catalog::read(
            &writer,
            Snapshot {
                head: initial.clone(),
                token,
            },
        )
        .unwrap();
        let mut normal = initial.next().unwrap();
        normal.mode = Mode::Normal;
        normal.initial_publish.complete = true;
        let prepared = catalog.prepare(&writer, normal, []).unwrap();
        prepared.publish(&mut catalog, &writer).unwrap();
        let head = catalog.snapshot().head.clone();
        server.reset_log();
        Self {
            server,
            writer,
            cleanup,
            library_id,
            writer_id,
            catalog,
            head,
            batch: 0,
        }
    }

    pub const fn options(now: u64) -> CleanupOptions {
        CleanupOptions::new(now)
    }

    pub fn preview(&self, options: &CleanupOptions) -> Result<SpacePreview, MaintenanceError> {
        Cleanup {
            version: &self.writer,
            store: &self.cleanup,
            options,
        }
        .preview()
    }

    pub fn confirm(
        &self,
        options: &CleanupOptions,
        preview: &SpacePreview,
        selection: &CleanupSelection,
    ) -> Result<CleanupReport, MaintenanceError> {
        Cleanup {
            version: &self.writer,
            store: &self.cleanup,
            options,
        }
        .confirm(preview, selection)
    }

    pub fn snapshot(&self) -> Snapshot {
        self.writer.head(None).unwrap().unwrap()
    }

    pub fn reload(&mut self) -> StoreResult<()> {
        self.catalog = Catalog::load(&self.writer)?;
        self.head = self.catalog.snapshot().head.clone();
        Ok(())
    }

    pub fn publish(&mut self, changes: impl IntoIterator<Item = Change>) -> Snapshot {
        self.batch += 1;
        let batch = self.batch;
        self.publish_as(self.writer_id, batch, changes)
    }

    pub fn publish_as(
        &mut self,
        writer_id: Uuid,
        batch_id: u64,
        changes: impl IntoIterator<Item = Change>,
    ) -> Snapshot {
        let base = self.catalog.snapshot().head.clone();
        let mut next = base.next().unwrap();
        let receipt = Receipt {
            writer_id,
            batch_id,
            intent_hash: Digest::of(format!("batch-{writer_id}-{batch_id}").as_bytes()),
            result: Outcome::Applied,
            result_version: next.version,
        };
        next.receipts.retain(|prior| prior.writer_id != writer_id);
        next.receipts.push(receipt);
        let prepared = self.catalog.prepare(&self.writer, next, changes).unwrap();
        prepared.publish(&mut self.catalog, &self.writer).unwrap();
        self.head = self.catalog.snapshot().head.clone();
        self.catalog.snapshot().clone()
    }

    pub fn upload(&self, bytes: &[u8], space: Uuid, songs: Vec<Uuid>) -> Resource {
        let resource = Resource {
            digest: Digest::of(bytes),
            byte_len: bytes.len() as u64,
            resource_space_id: space,
            kind: ResourceKind::Audio,
            mime: "audio/flac".into(),
            songs,
        };
        let mut reader = bytes;
        self.writer.create(&resource, &mut reader).unwrap();
        resource
    }

    pub fn read(&self, resource: &Resource) -> Vec<u8> {
        let mut stream = self.writer.open(resource, Start::Beginning).unwrap();
        let mut bytes = Vec::new();
        stream.reader.read_to_end(&mut bytes).unwrap();
        bytes
    }

    pub fn song(song_id: Uuid, audio: Digest, path: &str) -> Record {
        Record::Song {
            song_id,
            audio,
            path: RelativeMediaPath::new(path).unwrap(),
            added_at: 1,
            title: Some("song".into()),
            artist: None,
            album: None,
            lyrics: None,
            cover: None,
        }
    }

    pub const fn resource_record(resource: Resource) -> Record {
        Record::Resource { resource }
    }

    pub fn claim(
        &self,
        space: Uuid,
        digest: Digest,
        byte_len: u64,
        state: echo_core::domain::object_store::ClaimState,
        modified: u64,
    ) -> (String, Vec<u8>) {
        use echo_core::domain::object_store::{claim_key, Claim};
        let claim = Claim {
            format_version: 1,
            library_id: self.library_id,
            resource_space_id: space,
            digest,
            byte_len,
            writer_id: self.writer_id,
            attempt_id: Uuid::new_v4(),
            sequence: 1,
            state,
        };
        let key = claim_key(space, digest);
        let bytes = claim.encode().unwrap();
        self.server.seed_at(&key, &bytes, modified);
        (key, bytes)
    }

    pub fn orphan_fixture(&mut self) -> (Resource, Resource, Uuid) {
        let space = self.space();
        let song_id = Uuid::new_v4();
        let old = self.upload(b"old-audio", space, vec![song_id]);
        self.publish([
            Change::from(Self::resource_record(old.clone())),
            Change::from(Self::song(song_id, old.digest, "media/old.flac")),
        ]);
        let new = self.upload(b"new-audio", space, vec![song_id]);
        self.publish([
            Change::Remove(ObjectKey::resource(old.digest)),
            Change::from(Self::resource_record(new.clone())),
            Change::from(Self::song(song_id, new.digest, "media/old.flac")),
        ]);
        (old, new, song_id)
    }

    pub const fn space(&self) -> Uuid {
        self.catalog.snapshot().head.resource_space_id
    }

    pub fn failure(&self, resource: &Resource, reason: RepairReason) -> RepairFailure {
        let head = &self.snapshot().head;
        RepairFailure::for_resource(
            head.library_id,
            head.generation,
            head.version,
            resource,
            reason,
        )
        .unwrap()
    }

    pub fn repair<'a>(
        &'a self,
        originals: &'a dyn LocalOriginalSource,
        root: LibraryRootId,
    ) -> Repair<'a> {
        Repair {
            version: &self.writer,
            content: &self.writer,
            originals,
            root,
        }
    }
}

/// Local originals backed by a private temporary directory. Tests write the
/// trusted file through this source so repair never reaches the real library.
pub struct FsOriginals {
    dir: tempfile::TempDir,
}

impl FsOriginals {
    pub fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    pub fn write(&self, path: &str, bytes: &[u8]) {
        let target = self.dir.path().join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(target, bytes).unwrap();
    }
}

impl LocalOriginalSource for FsOriginals {
    fn open(
        &self,
        _root: LibraryRootId,
        path: &LibraryRelativePath,
    ) -> Result<Option<Box<dyn Read + Send>>, Error> {
        let target = self.dir.path().join(path.as_str());
        match File::open(target) {
            Ok(file) => Ok(Some(Box::new(file))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::Unavailable {
                resource: "test original".into(),
                hint: "test original is unreadable".into(),
                source: Some(Box::new(error)),
            }),
        }
    }
}

pub fn repair_source(
    path: &str,
) -> echo_core::application::object_store::maintenance::RepairSource {
    echo_core::application::object_store::maintenance::RepairSource {
        path: LibraryRelativePath::new(path).unwrap(),
    }
}
