//! Real endpoint checks are never part of the offline workspace suite.
#[path = "support/rustfs.rs"]
mod rustfs;

use echo_core::application::object_store::maintenance::{
    Repair, RepairAction, RepairFailure, RepairReason, RepairSource, RepairStatus,
};
use echo_core::application::object_store::{Catalog, Change};
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_core::application::ports::object_store::{
    Condition, ContentStore, ContentStream, LocalOriginalSource, Snapshot, Start, StoreError,
    StoreResult, VersionStore,
};
use echo_core::domain::library::LibraryRelativePath;
use echo_core::domain::object_store::{
    Digest, Head, Kind, Mode, ObjectKey, Outcome, PageRef, Receipt, Record, Resource, ResourceKind,
};
use echo_core::error::Error;
use echo_core::{LibraryRootId, RelativeMediaPath};
use echo_object_store::S3Client;
use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicUsize, Ordering};
use uuid::Uuid;

struct CountingClient<'a> {
    inner: &'a S3Client,
    opens: AtomicUsize,
    creates: AtomicUsize,
    publications: AtomicUsize,
}

impl<'a> CountingClient<'a> {
    const fn new(inner: &'a S3Client) -> Self {
        Self {
            inner,
            opens: AtomicUsize::new(0),
            creates: AtomicUsize::new(0),
            publications: AtomicUsize::new(0),
        }
    }

    fn reset(&self) {
        self.opens.store(0, Ordering::SeqCst);
        self.creates.store(0, Ordering::SeqCst);
        self.publications.store(0, Ordering::SeqCst);
    }

    fn opens(&self) -> usize {
        self.opens.load(Ordering::SeqCst)
    }

    fn creates(&self) -> usize {
        self.creates.load(Ordering::SeqCst)
    }

    fn publications(&self) -> usize {
        self.publications.load(Ordering::SeqCst)
    }
}

impl VersionStore for CountingClient<'_> {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        self.inner.head(known)
    }

    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String> {
        self.publications.fetch_add(1, Ordering::SeqCst);
        self.inner.publish(condition, candidate)
    }

    fn page(&self, reference: &PageRef) -> StoreResult<Vec<u8>> {
        self.inner.page(reference)
    }

    fn create_page(&self, reference: &PageRef, bytes: &[u8]) -> StoreResult<()> {
        self.inner.create_page(reference, bytes)
    }
}

impl ContentStore for CountingClient<'_> {
    fn open(&self, resource: &Resource, start: Start<'_>) -> StoreResult<ContentStream> {
        self.opens.fetch_add(1, Ordering::SeqCst);
        self.inner.open(resource, start)
    }

    fn create(&self, resource: &Resource, reader: &mut dyn Read) -> StoreResult<String> {
        self.creates.fetch_add(1, Ordering::SeqCst);
        self.inner.create(resource, reader)
    }
}

struct BytesOriginals {
    path: LibraryRelativePath,
    bytes: Vec<u8>,
}

impl LocalOriginalSource for BytesOriginals {
    fn open(
        &self,
        _root: LibraryRootId,
        path: &LibraryRelativePath,
    ) -> Result<Option<Box<dyn Read + Send>>, Error> {
        if path == &self.path {
            Ok(Some(Box::new(Cursor::new(self.bytes.clone()))))
        } else {
            Ok(None)
        }
    }
}

struct PurgeOnDrop<'a>(&'a S3Client);

impl Drop for PurgeOnDrop<'_> {
    fn drop(&mut self) {
        let _ = purge(self.0);
    }
}

fn purge(cleanup: &S3Client) -> StoreResult<()> {
    for object in cleanup.list_objects("")? {
        let meta = cleanup.head_object(&object.key)?;
        match cleanup.delete_object(&object.key, &meta.token) {
            Ok(()) | Err(StoreError::Missing) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn init_root(writer: &S3Client, library_id: Uuid, writer_id: Uuid) -> Catalog {
    let initial = Head::initial(library_id, writer_id);
    let token = writer.publish(Condition::Create, &initial).unwrap();
    let mut catalog = Catalog::read(
        writer,
        Snapshot {
            head: initial.clone(),
            token,
        },
    )
    .unwrap();
    let mut normal = initial.next().unwrap();
    normal.mode = Mode::Normal;
    normal.initial_publish.complete = true;
    let prepared = catalog.prepare(writer, normal, []).unwrap();
    prepared.publish(&mut catalog, writer).unwrap();
    catalog
}

fn publish_fixture(
    writer: &S3Client,
    mut catalog: Catalog,
    writer_id: Uuid,
    missing: &Resource,
    missing_song: Uuid,
    intact: &Resource,
    intact_song: Uuid,
) -> Catalog {
    let mut next = catalog.snapshot().head.next().unwrap();
    next.receipts.push(Receipt {
        writer_id,
        batch_id: 1,
        intent_hash: Digest::of(b"rustfs-repair-fixture"),
        result: Outcome::Applied,
        result_version: next.version,
    });
    let prepared = catalog
        .prepare(
            writer,
            next,
            [
                Change::from(Record::Resource {
                    resource: missing.clone(),
                }),
                Change::from(song_record(missing_song, missing.digest, "missing.flac")),
                Change::from(Record::Resource {
                    resource: intact.clone(),
                }),
                Change::from(song_record(intact_song, intact.digest, "intact.flac")),
            ],
        )
        .unwrap();
    prepared.publish(&mut catalog, writer).unwrap();
    catalog
}

fn song_record(song_id: Uuid, audio: Digest, path: &str) -> Record {
    Record::Song {
        song_id,
        audio,
        path: RelativeMediaPath::new(path).unwrap(),
        added_at: 1,
        title: Some("rustfs repair".into()),
        artist: None,
        album: None,
        lyrics: None,
        cover: None,
    }
}

fn upload(writer: &S3Client, bytes: &[u8], space: Uuid, song_id: Uuid) -> Resource {
    let resource = Resource {
        digest: Digest::of(bytes),
        byte_len: bytes.len() as u64,
        resource_space_id: space,
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![song_id],
    };
    let mut reader = bytes;
    writer.create(&resource, &mut reader).unwrap();
    resource
}

#[test]
#[ignore = "requires explicit isolated RustFS test credentials"]
fn conditional_transfer_and_limited_claim_permissions() {
    let (mut writer, cleanup) = rustfs::clients();
    let capabilities = writer
        .verify_transfer_contract(&cleanup)
        .expect("isolated RustFS transfer contract");
    assert!(
        !capabilities.writer_may_delete_claims,
        "expected restricted writer to receive 403"
    );
}

#[test]
#[ignore = "requires explicit isolated RustFS test credentials"]
#[allow(clippy::too_many_lines)] // One end-to-end acceptance scenario.
fn repair_404_then_offline_consumer_retry_without_delete_or_probes() {
    let env = rustfs::TestEnvironment::load();
    let root = format!("repair-{}", Uuid::new_v4());
    let library_prefix = format!("{root}/pages");
    let (mut writer, cleanup) = env.clients(&library_prefix);
    let purge_client = env.build_client(env.origin(), &root, env.ca_pem(), true);
    let _guard = PurgeOnDrop(&purge_client);
    let probe = writer
        .verify_conditions()
        .expect("isolated RustFS condition probe");
    if let Some(key) = probe.residual {
        let meta = cleanup.head_object(&key).unwrap();
        cleanup.delete_object(&key, &meta.token).unwrap();
    }
    assert!(purge_client.list_objects("").unwrap().is_empty());

    let library_id = Uuid::new_v4();
    let writer_id = Uuid::new_v4();
    let missing_bytes = b"rustfs-repair-audio-missing";
    let intact_bytes = b"rustfs-repair-audio-intact!";
    let missing_song = Uuid::new_v4();
    let intact_song = Uuid::new_v4();
    let catalog = init_root(&writer, library_id, writer_id);
    let space = catalog.snapshot().head.resource_space_id;
    let missing = upload(&writer, missing_bytes, space, missing_song);
    let intact = upload(&writer, intact_bytes, space, intact_song);
    let old_key = missing.key();
    let intact_key = intact.key();
    let old_space = missing.resource_space_id;
    let catalog = publish_fixture(
        &writer,
        catalog,
        writer_id,
        &missing,
        missing_song,
        &intact,
        intact_song,
    );
    let before_head = catalog.snapshot().head.clone();
    let before_receipts = before_head.receipts.clone();
    let before_non_resource: Vec<_> = before_head
        .indexes
        .iter()
        .filter(|index| index.kind != Kind::Resource)
        .cloned()
        .collect();
    let meta = cleanup.head_object(&old_key).unwrap();
    cleanup.delete_object(&old_key, &meta.token).unwrap();
    assert!(matches!(
        cleanup.head_object(&old_key),
        Err(StoreError::Missing)
    ));

    // C encounters 404 on the old physical key.
    let consumer = env.build_client(env.origin(), &library_prefix, env.ca_pem(), false);
    let c_catalog = Catalog::load(&consumer).unwrap();
    let old_resource = match c_catalog.get(ObjectKey::resource(missing.digest)).unwrap() {
        Record::Resource { resource } => resource.clone(),
        _ => panic!("missing resource record"),
    };
    assert_eq!(old_resource.key(), old_key);
    assert_eq!(
        consumer.open(&old_resource, Start::Beginning).err(),
        Some(StoreError::Missing)
    );
    let failure = RepairFailure::for_resource(
        c_catalog.snapshot().head.library_id,
        c_catalog.snapshot().head.generation,
        c_catalog.snapshot().head.version,
        &old_resource,
        RepairReason::Missing,
    )
    .unwrap();
    assert_eq!(
        MaintenanceStore::delete_object(&writer, &intact_key, "\"etag\""),
        Err(StoreError::Denied),
        "writer credential has no original delete permission"
    );

    // A repairs with the ordinary writer credential and a local trusted copy.
    let source_path = LibraryRelativePath::new("media/missing.flac").unwrap();
    let originals = BytesOriginals {
        path: source_path.clone(),
        bytes: missing_bytes.to_vec(),
    };
    let counting_writer = CountingClient::new(&writer);
    let repair = Repair {
        version: &counting_writer,
        content: &counting_writer,
        originals: &originals,
        root: LibraryRootId::new(),
    };
    let source = RepairSource { path: source_path };
    let inspection = repair.inspect(&failure, Some(&source)).unwrap();
    assert_eq!(inspection.action, RepairAction::Repair);
    counting_writer.reset();
    let outcome = repair.confirm(&inspection, Some(&source)).unwrap();
    assert!(matches!(
        outcome.status,
        RepairStatus::Repaired { created: true }
    ));
    assert_eq!(counting_writer.publications(), 2);
    assert_eq!(counting_writer.creates(), 1);
    let repaired = outcome.resource.clone().unwrap();
    assert_eq!(repaired.digest, missing.digest);
    assert_eq!(repaired.byte_len, missing.byte_len);
    assert_eq!(repaired.songs, vec![missing_song]);
    assert_ne!(repaired.resource_space_id, old_space);
    assert_ne!(repaired.key(), old_key);
    let exit = outcome.exit.as_ref().unwrap();
    assert_eq!(exit.resource_space_id, repaired.resource_space_id);
    assert_eq!(exit.previous_resource_space_id, old_space);

    // Repair issued no delete and did not overwrite the intact physical key.
    assert_eq!(
        MaintenanceStore::delete_object(&writer, &old_key, "\"etag\""),
        Err(StoreError::Denied)
    );
    assert!(matches!(
        cleanup.head_object(&old_key),
        Err(StoreError::Missing)
    ));
    assert_eq!(
        cleanup.read_object(&intact_key, 1024).unwrap(),
        intact_bytes
    );
    let after_catalog = Catalog::load(&writer).unwrap();
    assert_eq!(after_catalog.snapshot().head.receipts, before_receipts);
    assert_eq!(
        after_catalog
            .snapshot()
            .head
            .indexes
            .iter()
            .filter(|index| index.kind != Kind::Resource)
            .cloned()
            .collect::<Vec<_>>(),
        before_non_resource
    );
    assert_eq!(
        after_catalog.get(ObjectKey::resource(intact.digest)),
        Some(&Record::Resource { resource: intact })
    );
    assert_eq!(
        after_catalog.get(ObjectKey::resource(missing.digest)),
        Some(&Record::Resource {
            resource: repaired.clone()
        })
    );
    assert_eq!(
        cleanup.read_object(&repaired.key(), 1024).unwrap(),
        missing_bytes
    );
    let keys = cleanup.list_objects("").unwrap();
    assert!(keys
        .iter()
        .all(|object| !object.key.starts_with("claims/") && !object.key.starts_with("probe/")));
    assert!(cleanup.list_multipart_uploads("").unwrap().is_empty());

    // Old space can never be re-registered by a normal publication.
    let stale_catalog = Catalog::load(&writer).unwrap();
    let mut stale_next = stale_catalog.snapshot().head.next().unwrap();
    stale_next.receipts.push(Receipt {
        writer_id: Uuid::new_v4(),
        batch_id: 1,
        intent_hash: Digest::of(b"rustfs-reregister-old-space"),
        result: Outcome::Applied,
        result_version: stale_next.version,
    });
    let stale_resource = Resource {
        resource_space_id: old_space,
        ..repaired.clone()
    };
    let rejected = stale_catalog.prepare(
        &writer,
        stale_next,
        [Change::from(Record::Resource {
            resource: stale_resource,
        })],
    );
    assert!(matches!(
        rejected,
        Err(StoreError::Protocol(
            echo_core::domain::object_store::ProtocolError::Reference
        ))
    ));

    // A is offline. C retries, resolves the new key, and fetches only that key.
    let counting_consumer = CountingClient::new(&consumer);
    counting_consumer.reset();
    let c_next = Catalog::load(&counting_consumer).unwrap();
    assert_eq!(counting_consumer.opens(), 0);
    let new_resource = match c_next.get(ObjectKey::resource(missing.digest)).unwrap() {
        Record::Resource { resource } => resource.clone(),
        _ => panic!("repaired resource record"),
    };
    assert_eq!(new_resource, repaired);
    let mut stream = counting_consumer
        .open(&new_resource, Start::Beginning)
        .expect("consumer resolves repaired physical key");
    let mut downloaded = Vec::new();
    stream.reader.read_to_end(&mut downloaded).unwrap();
    assert_eq!(downloaded, missing_bytes);
    assert_eq!(counting_consumer.opens(), 1);
    assert_eq!(counting_consumer.creates(), 0);
    assert_eq!(counting_consumer.publications(), 0);
    assert!(matches!(
        cleanup.head_object(&old_key),
        Err(StoreError::Missing)
    ));

    // Explicit cleanup of this isolated prefix leaves zero residue.
    purge(&purge_client).unwrap();
    assert!(purge_client.list_objects("").unwrap().is_empty());
    assert!(purge_client.list_multipart_uploads("").unwrap().is_empty());
}
