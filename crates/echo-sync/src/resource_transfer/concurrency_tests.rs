//! A stalled source must not serialize unrelated peers or binding partitions.

use std::io::{Cursor, Read};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use echo_core::domain::sync::{
    AuthorityId, DeviceId, Epoch, LibraryId, SharedResourceKind, SyncBinding,
};

use super::{FileResourceStore, PrepareResource, ResourceTransferPort};
use crate::protocol::ResourceRefDto;

fn request(binding: SyncBinding, bytes: &[u8]) -> PrepareResource {
    PrepareResource {
        binding,
        resource: ResourceRefDto {
            kind: SharedResourceKind::Audio,
            content_hash: blake3::hash(bytes).to_hex().to_string(),
            length: u64::try_from(bytes.len()).unwrap(),
            media_type: "audio/flac".into(),
            relative_path: "media/track.flac".into(),
        },
    }
}

fn binding() -> SyncBinding {
    SyncBinding {
        library_id: LibraryId::new(),
        authority_id: AuthorityId::new(),
        epoch: Epoch::INITIAL,
    }
}

struct ParkedReader {
    entered: Option<mpsc::Sender<()>>,
    release: mpsc::Receiver<()>,
    bytes: Cursor<Vec<u8>>,
}

impl Read for ParkedReader {
    fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
        if let Some(entered) = self.entered.take() {
            entered.send(()).unwrap();
            self.release.recv().unwrap();
        }
        self.bytes.read(output)
    }
}

#[test]
fn a_stalled_local_source_does_not_block_a_different_peers_resource() {
    independent_transfer_during_import(false);
}

#[test]
fn a_stalled_local_source_does_not_block_a_different_binding() {
    independent_transfer_during_import(true);
}

fn independent_transfer_during_import(separate_binding: bool) {
    let temporary = tempfile::tempdir().unwrap();
    let store = Arc::new(FileResourceStore::new(temporary.path().canonicalize().unwrap()).unwrap());
    let first_binding = binding();
    let first = request(first_binding, b"first");
    let second = request(
        if separate_binding {
            binding()
        } else {
            first_binding
        },
        b"second",
    );
    let (entered, parked) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let source_store = store.clone();
    let source = std::thread::spawn(move || {
        source_store.import_local_reader(
            DeviceId::new(),
            &first,
            &mut ParkedReader {
                entered: Some(entered),
                release: resume,
                bytes: Cursor::new(b"first".to_vec()),
            },
        )
    });
    parked.recv_timeout(Duration::from_secs(2)).unwrap();
    let peer_store = store;
    let (finished, completion) = mpsc::channel();
    let peer = std::thread::spawn(move || {
        let result =
            peer_store.import_reader(DeviceId::new(), &second, &mut Cursor::new(b"second"));
        finished.send(result.is_ok()).unwrap();
        result
    });
    let independent = completion.recv_timeout(Duration::from_secs(2));
    // Always release the source before asserting, including the regression case.
    release.send(()).unwrap();
    assert!(source.join().unwrap().unwrap().complete);
    assert!(peer.join().unwrap().unwrap().complete);
    assert!(
        independent.unwrap(),
        "unrelated bytes must publish before the source resumes"
    );
}

#[test]
fn same_content_is_serialized_and_cleanup_waits_for_active_imports() {
    let temporary = tempfile::tempdir().unwrap();
    let store = Arc::new(FileResourceStore::new(temporary.path().canonicalize().unwrap()).unwrap());
    let binding = binding();
    let resource = request(binding, b"first");
    let (entered, parked) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let source_store = store.clone();
    let source_request = resource.clone();
    let source = std::thread::spawn(move || {
        source_store.import_local_reader(
            DeviceId::new(),
            &source_request,
            &mut ParkedReader {
                entered: Some(entered),
                release: resume,
                bytes: Cursor::new(b"first".to_vec()),
            },
        )
    });
    parked.recv_timeout(Duration::from_secs(2)).unwrap();
    let partition = store.locks.partition(binding).unwrap();
    let content = partition.resource(&resource.resource.content_hash).unwrap();
    assert!(
        content.try_lock().is_err(),
        "the same content must retain one serialization boundary"
    );
    assert!(
        partition.lifecycle.try_write().is_err(),
        "cleanup cannot delete an active import"
    );
    release.send(()).unwrap();
    assert!(source.join().unwrap().unwrap().complete);
    assert!(partition.lifecycle.try_write().is_ok());
    store.verify_complete(binding, &resource.resource).unwrap();
}

#[test]
fn active_cache_cleanup_does_not_queue_a_writer_in_front_of_unrelated_transfers() {
    let temporary = tempfile::tempdir().unwrap();
    let store = Arc::new(FileResourceStore::new(temporary.path().canonicalize().unwrap()).unwrap());
    let binding = binding();
    let completed = request(binding, b"completed");
    store
        .import_reader(DeviceId::new(), &completed, &mut Cursor::new(b"completed"))
        .unwrap();
    let stale = request(binding, b"stale");
    let stale_owner = DeviceId::new();
    let stale_progress = store.prepare(stale_owner, &stale).unwrap();
    let stale_checkpoint = store
        .directory(binding)
        .unwrap()
        .join(format!("{}.json", stale_progress.upload_id));

    let (entered, parked) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let source_store = Arc::clone(&store);
    let source = std::thread::spawn(move || {
        source_store.import_local_reader(
            DeviceId::new(),
            &request(binding, b"first"),
            &mut ParkedReader {
                entered: Some(entered),
                release: resume,
                bytes: Cursor::new(b"first".to_vec()),
            },
        )
    });
    parked.recv_timeout(Duration::from_secs(2)).unwrap();

    let (finished, cleanup_result) = mpsc::channel();
    let cleanup_store = Arc::clone(&store);
    let hash = completed.resource.content_hash.clone();
    let cleanup = std::thread::spawn(move || {
        finished
            .send([
                cleanup_store.cleanup_resources(binding, &[hash]),
                cleanup_store.cleanup_stale(binding, &[], Duration::ZERO),
            ])
            .unwrap();
    });
    let (finished, peer_result) = mpsc::channel();
    let peer_store = Arc::clone(&store);
    let peer = std::thread::spawn(move || {
        finished
            .send(peer_store.import_reader(
                DeviceId::new(),
                &request(binding, b"second"),
                &mut Cursor::new(b"second"),
            ))
            .unwrap();
    });
    let cleanups = cleanup_result.recv_timeout(Duration::from_secs(2));
    let independent = peer_result.recv_timeout(Duration::from_secs(2));
    release.send(()).unwrap();
    source.join().unwrap().unwrap();
    cleanup.join().unwrap();
    peer.join().unwrap();
    for result in cleanups.expect("maintenance must not block behind an active transfer") {
        assert!(matches!(
            result,
            Err(super::TransferError::Storage(error))
                if error.kind() == std::io::ErrorKind::WouldBlock
        ));
    }
    assert!(independent.unwrap().unwrap().complete);

    store.verify_complete(binding, &completed.resource).unwrap();
    assert!(stale_checkpoint.exists());
    store
        .cleanup_resources(
            binding,
            std::slice::from_ref(&completed.resource.content_hash),
        )
        .unwrap();
    assert!(store.verify_complete(binding, &completed.resource).is_err());
    let retained = [b"first".as_slice(), b"second".as_slice()]
        .map(|bytes| blake3::hash(bytes).to_hex().to_string());
    store
        .cleanup_stale(binding, &retained, Duration::ZERO)
        .unwrap();
    assert!(!stale_checkpoint.exists());
}

#[test]
fn concurrent_peers_cannot_exceed_the_partition_upload_capacity() {
    let temporary = tempfile::tempdir().unwrap();
    let store = Arc::new(FileResourceStore::new(temporary.path().canonicalize().unwrap()).unwrap());
    let binding = binding();
    for index in 0..super::MAX_ACTIVE_UPLOADS - 1 {
        store
            .prepare(
                DeviceId::new(),
                &request(binding, format!("seed-{index}").as_bytes()),
            )
            .unwrap();
    }
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let peers = [b"overflow-a", b"overflow-b"].map(|bytes| {
        let store = store.clone();
        let barrier = barrier.clone();
        let declaration = request(binding, bytes);
        std::thread::spawn(move || {
            barrier.wait();
            store.prepare(DeviceId::new(), &declaration)
        })
    });
    barrier.wait();
    let outcomes = peers.map(|peer| peer.join().unwrap());
    assert_eq!(outcomes.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        outcomes
            .iter()
            .filter(|result| matches!(result, Err(super::TransferError::Capacity)))
            .count(),
        1
    );
    let parts = std::fs::read_dir(store.directory(binding).unwrap())
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|extension| extension == "part")
        })
        .count();
    assert_eq!(parts, super::MAX_ACTIVE_UPLOADS);
}
