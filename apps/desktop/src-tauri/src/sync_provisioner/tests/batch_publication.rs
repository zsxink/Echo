//! Bounded publication batches: a page larger than one batch must publish its
//! available objects even when another resource is missing. Each batch
//! persists all its completed associations in one transaction.

use super::*;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use echo_core::application::ports::{
    LibraryRepository, RemoteResourceJournalPort, RemoteResourcePublication, RemoteResourceTarget,
};
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::ids::{LibraryRootId, OperationId, SongId};
use echo_core::error::Error;
use echo_core::infrastructure::filesystem::{Blake3ContentHasher, RootConstrainedFileSystem};
use echo_sync::protocol::ResourceRefDto;
use echo_sync::resource_transfer::PrepareResource;

use crate::sync_provisioner::resource_publication::publish_remote_resource_batch;
use crate::sync_runtime::SyncCyclePort;

/// Records which journal finalization entry points a publication pass used.
/// One `finish_batch` carrying every object is the batching contract; `finish`
/// would mean the pass fell back to one transaction per object.
#[derive(Default)]
struct JournalCounts {
    finish: AtomicUsize,
    finish_batch: AtomicUsize,
    batch_objects: Mutex<Vec<Vec<ObjectKey>>>,
}

struct CountingJournal {
    blocked: Option<ObjectKey>,
    inner: Arc<SqliteDatabase>,
    counts: Arc<JournalCounts>,
}

impl RemoteResourceJournalPort for CountingJournal {
    fn prepare(&self, publication: &RemoteResourcePublication) -> Result<(), Error> {
        if self.blocked == Some(publication.object) {
            return Err(Error::conflict("target already claimed"));
        }
        self.inner.prepare(publication)
    }

    fn load(
        &self,
        root: LibraryRootId,
        operation: OperationId,
    ) -> Result<RemoteResourcePublication, Error> {
        self.inner.load(root, operation)
    }

    fn save(&self, publication: &RemoteResourcePublication) -> Result<(), Error> {
        self.inner.save(publication)
    }

    fn finish(&self, publication: &RemoteResourcePublication) -> Result<(), Error> {
        self.counts.finish.fetch_add(1, Ordering::SeqCst);
        self.inner.finish(publication)
    }

    fn finish_batch(
        &self,
        publications: &[RemoteResourcePublication],
    ) -> Result<Vec<Result<(), Error>>, Error> {
        self.counts.finish_batch.fetch_add(1, Ordering::SeqCst);
        self.counts.batch_objects.lock().unwrap().push(
            publications
                .iter()
                .map(|publication| publication.object)
                .collect(),
        );
        self.inner.finish_batch(publications)
    }

    fn incomplete(&self, root: LibraryRootId) -> Result<Vec<OperationId>, Error> {
        self.inner.incomplete(root)
    }
}

/// A replica batch of N objects must keep per-object directory commits and
/// journal bodies, but persist every completed association in one SQLite
/// transaction, in the input object order.
#[test]
fn one_batch_persists_every_completed_association_in_one_transaction() {
    check_publication_batch(None);
}

#[test]
fn preparation_conflict_does_not_block_earlier_or_later_objects() {
    check_publication_batch(Some(2));
}

#[allow(clippy::too_many_lines)]
fn check_publication_batch(blocked_index: Option<usize>) {
    let directory = tempfile::tempdir().unwrap();
    let runtime = echo_desktop::runtime::app::assemble(
        &directory.path().join("replica.sqlite"),
        &directory.path().join("covers"),
    )
    .unwrap();
    let database = runtime.database.clone();
    let root_path = directory.path().join("library");
    std::fs::create_dir_all(root_path.join("media")).unwrap();
    prepared_empty_library(&root_path);
    let root = derive_root_id(&root_path.canonicalize().unwrap());
    runtime.registry.register(root, &root_path);
    LibraryRepository::upsert(
        database.as_ref(),
        &LibraryRoot::new(root, root_path.clone(), true, true),
    )
    .unwrap();
    let binding = head(1, 1).binding;
    database.bind_sync_library(binding, true, root).unwrap();
    let owner = DeviceId::from_uuid(database.current_device_id().as_uuid());
    let store = Arc::new(
        FileResourceStore::new(
            directory
                .path()
                .canonicalize()
                .unwrap()
                .join("private-resources"),
        )
        .unwrap(),
    );

    let count = 5usize;
    let mut objects = Vec::with_capacity(count);
    let mut expected_bytes = Vec::with_capacity(count);
    let mut previous = None;
    for index in 0..count {
        let song = SongId::new();
        let bytes = format!("batched publication audio {index}").into_bytes();
        let relative_path = format!("media/{song}.flac");
        let manifest = SharedResourceManifest::new(
            SharedResourceKind::Audio,
            ResourceDigest::from_bytes(*blake3::hash(&bytes).as_bytes()),
            bytes.len() as u64,
            "audio/flac".to_owned(),
            &relative_path,
        )
        .unwrap();
        let (_, mutation) = publish_test_song(
            database.as_ref(),
            binding,
            song,
            u64::try_from(index).unwrap() + 1,
            previous,
            vec![manifest.clone()],
        );
        previous = Some(mutation);
        store
            .import_reader(
                owner,
                &PrepareResource {
                    binding,
                    resource: ResourceRefDto::from(&manifest),
                },
                &mut std::io::Cursor::new(&bytes),
            )
            .unwrap();
        objects.push((
            ObjectKey::Song(song),
            vec![RemoteResourceTarget {
                manifest,
                expected_old_digest: None,
            }],
        ));
        expected_bytes.push(bytes);
    }

    let blocked = blocked_index.map(|index| objects[index].0);
    let counts = Arc::new(JournalCounts::default());
    let deps = RemoteResourcePublishDeps {
        fs: Arc::new(RootConstrainedFileSystem::new(runtime.registry.clone())),
        hasher: Arc::new(Blake3ContentHasher::new(runtime.registry)),
        journal: Arc::new(CountingJournal {
            blocked,
            inner: database.clone(),
            counts: Arc::clone(&counts),
        }),
    };
    let report =
        publish_remote_resource_batch(deps, database.as_ref(), &store, binding, root, &objects)
            .expect("every staged resource publishes");
    assert_eq!(report.completed, count - usize::from(blocked.is_some()));
    assert_eq!(report.pending, blocked.into_iter().collect::<Vec<_>>());
    assert_eq!(report.failure.is_some(), blocked.is_some());

    assert_eq!(
        counts.finish.load(Ordering::SeqCst),
        0,
        "a batch must not fall back to one finish transaction per object"
    );
    assert_eq!(
        counts.finish_batch.load(Ordering::SeqCst),
        1,
        "one persistence transaction carries the whole batch"
    );
    assert_eq!(
        *counts.batch_objects.lock().unwrap(),
        vec![objects
            .iter()
            .map(|(object, _)| *object)
            .filter(|object| Some(*object) != blocked)
            .collect::<Vec<_>>()],
        "the batch keeps the input object order"
    );
    assert!(
        RemoteResourceJournalPort::incomplete(database.as_ref(), root)
            .unwrap()
            .is_empty(),
        "every journal body completed in the shared transaction"
    );
    for ((object, targets), bytes) in objects.iter().zip(&expected_bytes) {
        if Some(*object) == blocked {
            assert!(!database.remote_resource_media_ready(root, *object).unwrap());
            continue;
        }
        assert!(database.remote_resource_media_ready(root, *object).unwrap());
        let published = database
            .local_remote_resource_path(root, *object, &targets[0].manifest)
            .unwrap()
            .expect("association is durable");
        assert_eq!(
            std::fs::read(root_path.join(published.normalized())).unwrap(),
            *bytes
        );
    }
}

/// A first-time replica sync with more objects than one batch used to stage
/// the whole page before publishing anything, so one missing resource left
/// every song unavailable. Even the later batch must publish its ready object.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn a_missing_resource_defers_only_its_object_and_retries_after_the_deadline() {
    use echo_core::domain::ids::SongId;

    let fixture = LanMergeFixture::new().await;
    let host_resources = FileResourceStore::new(
        fixture
            .directory
            .path()
            .canonicalize()
            .unwrap()
            .join("host-resources"),
    )
    .unwrap();

    // One full batch, followed by one missing object and one ready object.
    let song_count = RESOURCE_PUBLICATION_BATCH_OBJECTS + 2;
    let mut songs = Vec::with_capacity(song_count);
    let mut previous = fixture.host_mutation;
    for index in 0..song_count {
        let id = SongId::new();
        let bytes = format!("batch publication audio {index}").into_bytes();
        let relative_path = format!("media/{id}.flac");
        let manifest = SharedResourceManifest::new(
            SharedResourceKind::Audio,
            ResourceDigest::from_bytes(*blake3::hash(&bytes).as_bytes()),
            bytes.len() as u64,
            "audio/flac".to_owned(),
            &relative_path,
        )
        .unwrap();
        let (_, mutation) = publish_test_song(
            &fixture.host,
            fixture.peer.binding,
            id,
            u64::try_from(index).unwrap() + 2,
            Some(previous),
            vec![manifest.clone()],
        );
        previous = mutation;
        songs.push((id, manifest, bytes));
    }
    // `pending_remote_resource_sets` orders by object type then object UUID;
    // every object here is a song, so the UUID order selects the same object
    // that lands in the second batch.
    songs.sort_by_key(|(id, _, _)| id.to_string());
    let first_missing = RESOURCE_PUBLICATION_BATCH_OBJECTS;
    for (index, (_, manifest, bytes)) in songs.iter().enumerate() {
        if index == first_missing {
            continue;
        }
        host_resources
            .import_reader(
                fixture.peer.host_device_id,
                &PrepareResource {
                    binding: fixture.peer.binding,
                    resource: ResourceRefDto::from(manifest),
                },
                &mut std::io::Cursor::new(bytes),
            )
            .unwrap();
    }

    assert_eq!(
        fixture
            .provisioner
            .merge_peer_library(
                &fixture.client,
                &fixture.peer,
                &fixture.endpoint,
                &fixture.resources,
                fixture.root,
            )
            .await,
        Err(SyncRuntimeError::SyncResourceUnavailable)
    );

    let pending = fixture
        .replica
        .pending_remote_resource_sets(fixture.root)
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].0, ObjectKey::Song(songs[first_missing].0));
    assert_eq!(
        fixture
            .provisioner
            .publication_notifications
            .roots_and_batches()
            .len(),
        2,
        "both batches publish and notify for their ready objects"
    );
    let notifications_before_retry = fixture
        .provisioner
        .publication_notifications
        .roots_and_batches();
    let pending_catalog_changed = Arc::clone(&fixture.provisioner.pending_catalog_changed);
    assert_eq!(notifications_before_retry[0].0, fixture.root);
    assert!(pending_catalog_changed.load(Ordering::Acquire));

    assert!(fixture.provisioner.publication_retry_delay().is_some());
    fixture
        .provisioner
        .publication_maintenance
        .lock()
        .unwrap()
        .set_retry_deadlines(Instant::now() + Duration::from_secs(60));
    host_resources
        .import_reader(
            fixture.peer.host_device_id,
            &PrepareResource {
                binding: fixture.peer.binding,
                resource: ResourceRefDto::from(&songs[first_missing].1),
            },
            &mut std::io::Cursor::new(&songs[first_missing].2),
        )
        .unwrap();
    // Filling bytes on the host alone sends no new declaration. The completed
    // download for the other object must also leave this backoff intact.
    assert_eq!(
        fixture
            .provisioner
            .publish_remote_resources(
                &fixture.client,
                &fixture.peer,
                &fixture.endpoint,
                fixture.root,
                &fixture.resources,
            )
            .await,
        Err(SyncRuntimeError::SyncResourceUnavailable)
    );
    fixture
        .provisioner
        .publication_maintenance
        .lock()
        .unwrap()
        .set_retry_deadlines(Instant::now());
    fixture
        .provisioner
        .publish_remote_resources(
            &fixture.client,
            &fixture.peer,
            &fixture.endpoint,
            fixture.root,
            &fixture.resources,
        )
        .await
        .unwrap();
    assert_eq!(fixture.provisioner.publication_retry_delay(), None);
    assert_eq!(
        fixture
            .provisioner
            .publication_notifications
            .roots_and_batches()
            .len(),
        3,
        "the recovered object notifies once more"
    );
    let notifications = fixture
        .provisioner
        .publication_notifications
        .roots_and_batches();
    assert!(notifications.iter().all(|(root, _)| *root == fixture.root));
    assert_ne!(notifications[0].1, notifications[1].1);
    assert!(pending_catalog_changed.load(Ordering::Acquire));
    pending_catalog_changed.store(false, Ordering::Release);

    // Re-running committed batches adds no further notifications.
    fixture
        .provisioner
        .publish_remote_resources(
            &fixture.client,
            &fixture.peer,
            &fixture.endpoint,
            fixture.root,
            &fixture.resources,
        )
        .await
        .unwrap();
    assert_eq!(
        fixture
            .provisioner
            .publication_notifications
            .roots_and_batches(),
        notifications
    );
    assert!(!pending_catalog_changed.load(Ordering::Acquire));
}
