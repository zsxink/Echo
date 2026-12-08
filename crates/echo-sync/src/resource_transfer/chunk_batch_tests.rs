//! A batch advances the durable checkpoint only after all its bytes are ready.

use super::*;
use echo_core::domain::sync::{AuthorityId, Epoch, LibraryId, SharedResourceKind};
use std::cell::Cell;
use std::io;

#[derive(Clone, Copy, Default)]
struct Syncs {
    part: usize,
    directory: usize,
    fail_part: bool,
    fail_directory: bool,
}

thread_local! {
    static SYNCS: Cell<Syncs> = Cell::new(Syncs::default());
}

fn record_sync(directory: bool) -> Result<(), TransferError> {
    SYNCS.with(|state| {
        let mut counts = state.get();
        let fail = if directory {
            counts.directory += 1;
            counts.fail_directory
        } else {
            counts.part += 1;
            counts.fail_part
        };
        state.set(counts);
        if fail {
            Err(io::Error::other("injected resource sync failure").into())
        } else {
            Ok(())
        }
    })
}

pub(super) fn before_checkpoint_directory_sync() -> Result<(), TransferError> {
    record_sync(true)
}

pub(super) fn before_part_sync() -> Result<(), TransferError> {
    record_sync(false)
}

fn request(bytes: &[u8]) -> PrepareResource {
    PrepareResource {
        binding: SyncBinding {
            library_id: LibraryId::new(),
            authority_id: AuthorityId::new(),
            epoch: Epoch::INITIAL,
        },
        resource: ResourceRefDto {
            kind: SharedResourceKind::Audio,
            content_hash: blake3::hash(bytes).to_hex().to_string(),
            length: bytes.len() as u64,
            media_type: "audio/flac".into(),
            relative_path: "media/batch.flac".into(),
        },
    }
}

fn chunk(index: u32, bytes: &[u8]) -> ResourceChunk<'_> {
    ResourceChunk {
        index,
        digest: *blake3::hash(bytes).as_bytes(),
        bytes,
    }
}

#[test]
fn invalid_later_chunk_does_not_write_earlier_valid_bytes() {
    let temporary = tempfile::tempdir().unwrap();
    let store = FileResourceStore::new(temporary.path().canonicalize().unwrap()).unwrap();
    let bytes = vec![42; MAX_RESOURCE_CHUNK_BYTES + 3];
    let request = request(&bytes);
    let owner = DeviceId::new();
    let progress = store.prepare(owner, &request).unwrap();
    let part = store
        .directory(request.binding)
        .unwrap()
        .join(format!("{}.part", progress.upload_id));
    let first = chunk(0, &bytes[..MAX_RESOURCE_CHUNK_BYTES]);
    let wrong_length = chunk(1, b"xx");
    assert!(matches!(
        store.write_chunks(
            request.binding,
            owner,
            &progress.upload_id,
            &[first, wrong_length]
        ),
        Err(TransferError::Invalid)
    ));
    assert_eq!(fs::metadata(part).unwrap().len(), 0);
    assert!(store
        .prepare(owner, &request)
        .unwrap()
        .confirmed_chunks
        .is_empty());
}

#[test]
fn checkpoint_failure_preserves_the_prior_group_and_replays_to_one_blob() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let store = FileResourceStore::new(root.clone()).unwrap();
    let bytes = vec![42; MAX_RESOURCE_CHUNK_BYTES * 3 + 3];
    let request = request(&bytes);
    let owner = DeviceId::new();
    let progress = store.prepare(owner, &request).unwrap();
    let pieces: Vec<_> = bytes
        .chunks(MAX_RESOURCE_CHUNK_BYTES)
        .enumerate()
        .map(|(i, bytes)| chunk(u32::try_from(i).unwrap(), bytes))
        .collect();
    let write = |store: &FileResourceStore, chunks: &[ResourceChunk<'_>]| {
        store.write_chunks(request.binding, owner, &progress.upload_id, chunks)
    };
    SYNCS.set(Syncs::default());
    assert_eq!(
        write(&store, &pieces[..2]).unwrap().confirmed_chunks,
        [0, 1]
    );
    let syncs = SYNCS.get();
    assert_eq!((syncs.part, syncs.directory), (1, 1));
    let directory = store.directory(request.binding).unwrap();
    // Block temp checkpoint creation after the part bytes have been flushed.
    let temp = directory.join(format!("{}.json.tmp", progress.upload_id));
    fs::create_dir(&temp).unwrap();
    assert!(write(&store, &pieces[2..]).is_err());
    assert_eq!(
        fs::metadata(directory.join(format!("{}.part", progress.upload_id)))
            .unwrap()
            .len(),
        bytes.len() as u64,
        "new part bytes do not establish a checkpoint"
    );
    drop(store);
    let store = FileResourceStore::new(root).unwrap();
    let resumed = store.prepare(owner, &request).unwrap();
    assert_eq!(resumed.upload_id, progress.upload_id);
    assert_eq!(resumed.confirmed_chunks, [0, 1]);
    fs::remove_dir(temp).unwrap();
    assert_eq!(
        write(&store, &pieces[2..]).unwrap().confirmed_chunks,
        [0, 1, 2, 3]
    );
    assert!(
        store
            .complete(request.binding, owner, &progress.upload_id)
            .unwrap()
            .complete
    );
    assert!(write(&store, &pieces[2..]).unwrap().complete);
    assert!(matches!(
        write(&store, &[chunk(3, b"bad")]),
        Err(TransferError::Conflict)
    ));
    assert_eq!(
        fs::read_dir(directory)
            .unwrap()
            .filter(|entry| entry
                .as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "blob"))
            .count(),
        1
    );
}

#[test]
fn retries_cannot_acknowledge_a_checkpoint_until_its_directory_sync_succeeds() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let store = FileResourceStore::new(root.clone()).unwrap();
    let request = request(b"audio");
    let owner = DeviceId::new();
    let progress = store.prepare(owner, &request).unwrap();
    let chunks = [chunk(0, b"audio")];
    let write = |store: &FileResourceStore| {
        store.write_chunks(request.binding, owner, &progress.upload_id, &chunks)
    };

    SYNCS.set(Syncs {
        fail_part: true,
        ..Syncs::default()
    });
    assert!(matches!(write(&store), Err(TransferError::Storage(_))));
    assert!(store
        .prepare(owner, &request)
        .unwrap()
        .confirmed_chunks
        .is_empty());

    SYNCS.set(Syncs {
        fail_directory: true,
        ..Syncs::default()
    });
    // The checkpoint rename succeeded, but both resume paths must fail until
    // synchronizing its directory succeeds, even on a new store instance.
    assert!(matches!(write(&store), Err(TransferError::Storage(_))));
    drop(store);
    let store = FileResourceStore::new(root).unwrap();
    assert!(matches!(write(&store), Err(TransferError::Storage(_))));
    assert!(matches!(
        store.prepare(owner, &request),
        Err(TransferError::Storage(_))
    ));
    SYNCS.set(Syncs::default());
    assert_eq!(write(&store).unwrap().confirmed_chunks, [0]);
    assert_eq!(
        store.prepare(owner, &request).unwrap().confirmed_chunks,
        [0]
    );
    assert_eq!(
        SYNCS.get().part,
        0,
        "retry seals existing data without rewriting it"
    );
}

#[test]
fn completion_signal_advances_only_on_the_first_successful_seal() {
    let temporary = tempfile::tempdir().unwrap();
    let store = FileResourceStore::new(temporary.path().canonicalize().unwrap()).unwrap();
    let bytes = b"durable completion signal";
    let request = request(bytes);
    let owner = DeviceId::new();
    let upload = store.prepare(owner, &request).unwrap().upload_id;
    store
        .write_chunks(request.binding, owner, &upload, &[chunk(0, bytes)])
        .unwrap();

    SYNCS.set(Syncs {
        fail_directory: true,
        ..Syncs::default()
    });
    assert!(store.complete(request.binding, owner, &upload).is_err());
    assert!(store.complete(request.binding, owner, &upload).is_err());
    assert_eq!(store.completion_generation(), 0);
    SYNCS.set(Syncs::default());
    assert!(
        store
            .complete(request.binding, owner, &upload)
            .unwrap()
            .complete
    );
    assert_eq!(store.completion_generation(), 1);
    assert!(
        store
            .complete(request.binding, owner, &upload)
            .unwrap()
            .complete
    );
    assert!(store.prepare(owner, &request).unwrap().complete);
    assert_eq!(
        store.completion_generation(),
        1,
        "replayed ACKs cannot reset backoff"
    );
}
