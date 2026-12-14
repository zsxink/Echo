//! Publication concurrency through independent use cases sharing the same ports.

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::{mpsc, Arc, Barrier, Mutex};
use std::thread;
use std::time::Duration;

use super::*;
use crate::application::testing::{FakeFileHasher, FakeLibraryFileSystem};
use crate::domain::ids::SongId;
use crate::domain::sync::{ResourceDigest, SharedResourceKind, SharedResourceManifest};

const BUDGET: Duration = Duration::from_secs(5);
const BYTES: &[u8] = b"verified audio";

struct Gate {
    entered: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}

impl Gate {
    fn wait(self) {
        self.entered.send(()).unwrap();
        self.release
            .recv_timeout(BUDGET)
            .expect("release blocked operation");
    }
}

fn gate() -> (Gate, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    (
        Gate {
            entered: entered_tx,
            release: release_rx,
        },
        entered_rx,
        release_tx,
    )
}

struct BlockingReader {
    gate: Option<Gate>,
    content: Cursor<&'static [u8]>,
}

impl Read for BlockingReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if let Some(gate) = self.gate.take() {
            gate.wait();
        }
        self.content.read(buffer)
    }
}

#[derive(Default)]
struct Journal {
    entries: Mutex<HashMap<(LibraryRootId, OperationId), RemoteResourcePublication>>,
    replacement: Mutex<Option<RemoteResourcePublication>>,
    finish_gate: Mutex<Option<Gate>>,
    loads: Mutex<Option<mpsc::Sender<OperationId>>>,
}

impl RemoteResourceJournalPort for Journal {
    fn prepare(&self, publication: &RemoteResourcePublication) -> Result<(), Error> {
        self.entries.lock().unwrap().insert(
            (publication.root, publication.operation),
            publication.clone(),
        );
        Ok(())
    }

    fn load(
        &self,
        root: LibraryRootId,
        operation: OperationId,
    ) -> Result<RemoteResourcePublication, Error> {
        let publication = self
            .entries
            .lock()
            .unwrap()
            .get(&(root, operation))
            .cloned()
            .ok_or_else(|| Error::conflict("unknown publication"))?;
        let replacement = self.replacement.lock().unwrap().take();
        if let Some(replacement) = replacement {
            self.entries
                .lock()
                .unwrap()
                .insert((root, operation), replacement);
        }
        if let Some(sender) = self.loads.lock().unwrap().as_ref() {
            let _ = sender.send(operation);
        }
        Ok(publication)
    }

    fn save(&self, publication: &RemoteResourcePublication) -> Result<(), Error> {
        self.prepare(publication)
    }

    fn finish(&self, publication: &RemoteResourcePublication) -> Result<(), Error> {
        let mut publication = publication.clone();
        publication.completed = true;
        self.save(&publication)
    }

    fn finish_batch(
        &self,
        publications: &[RemoteResourcePublication],
    ) -> Result<Vec<Result<(), Error>>, Error> {
        let gate = self.finish_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.wait();
        }
        Ok(publications
            .iter()
            .map(|publication| self.finish(publication))
            .collect())
    }

    fn incomplete(&self, root: LibraryRootId) -> Result<Vec<OperationId>, Error> {
        Ok(self
            .entries
            .lock()
            .unwrap()
            .values()
            .filter(|publication| publication.root == root && !publication.completed)
            .map(|publication| publication.operation)
            .collect())
    }
}

struct Fixture {
    root: LibraryRootId,
    fs: Arc<FakeLibraryFileSystem>,
    journal: Arc<Journal>,
}

impl Fixture {
    fn new() -> Self {
        let root = LibraryRootId::new();
        Self {
            root,
            fs: Arc::new(FakeLibraryFileSystem::with_root(root)),
            journal: Arc::default(),
        }
    }

    fn publisher(&self) -> PublishRemoteResources {
        PublishRemoteResources::new(RemoteResourcePublishDeps {
            fs: self.fs.clone(),
            hasher: Arc::new(FakeFileHasher::new(self.fs.clone())),
            journal: self.journal.clone(),
        })
    }

    fn prepare(&self, root: LibraryRootId, object: ObjectKey) -> OperationId {
        prepare(&self.publisher(), root, object)
    }
}

fn prepare(
    publisher: &PublishRemoteResources,
    root: LibraryRootId,
    object: ObjectKey,
) -> OperationId {
    let operation = OperationId::new();
    let manifest = SharedResourceManifest::new(
        SharedResourceKind::Audio,
        ResourceDigest::from_bytes(*blake3::hash(BYTES).as_bytes()),
        BYTES.len() as u64,
        "audio/flac".to_owned(),
        &format!("media/{operation}.flac"),
    )
    .unwrap();
    publisher
        .prepare(
            root,
            operation,
            object,
            vec![RemoteResourceTarget {
                manifest,
                expected_old_digest: None,
            }],
        )
        .unwrap();
    operation
}

#[test]
fn blocked_stage_isolates_objects_and_roots_and_reloads_after_same_object_wait() {
    let fixture = Fixture::new();
    let root = fixture.root;
    let other_root = LibraryRootId::new();
    fixture.fs.add_root(other_root);
    let object = ObjectKey::Song(SongId::new());
    let operation = fixture.prepare(root, object);
    let next_operation = fixture.prepare(root, object);
    let (gate, entered, release) = gate();
    let publisher = fixture.publisher();
    let blocked = thread::spawn(move || {
        publisher.stage(
            root,
            operation,
            0,
            &mut BlockingReader {
                gate: Some(gate),
                content: Cursor::new(BYTES),
            },
        )
    });
    entered
        .recv_timeout(BUDGET)
        .expect("stage reached its reader");

    let (loaded_tx, loaded_rx) = mpsc::channel();
    *fixture.journal.loads.lock().unwrap() = Some(loaded_tx);
    let publisher = fixture.publisher();
    let (same_tx, same_rx) = mpsc::channel();
    let same = thread::spawn(move || {
        let result = publisher.stage(root, operation, 0, &mut Cursor::new(BYTES));
        same_tx.send(result).unwrap();
    });
    assert_eq!(loaded_rx.recv_timeout(BUDGET).unwrap(), operation);
    assert!(
        same_rx.recv_timeout(Duration::from_millis(100)).is_err(),
        "same object must wait for the staged stream"
    );

    let publisher = fixture.publisher();
    let (next_tx, next_rx) = mpsc::channel();
    let next = thread::spawn(move || {
        next_tx
            .send(publisher.stage(root, next_operation, 0, &mut Cursor::new(BYTES)))
            .unwrap();
    });
    assert_eq!(loaded_rx.recv_timeout(BUDGET).unwrap(), next_operation);
    assert!(
        next_rx.recv_timeout(Duration::from_millis(100)).is_err(),
        "a different operation on the same object must share the lock"
    );

    let (other_tx, other_rx) = mpsc::channel();
    let publisher = fixture.publisher();
    let other = thread::spawn(move || {
        for (root, object) in [(root, ObjectKey::Song(SongId::new())), (other_root, object)] {
            let operation = prepare(&publisher, root, object);
            publisher
                .stage(root, operation, 0, &mut Cursor::new(BYTES))
                .unwrap();
            assert!(publisher.resume(root, operation).unwrap().media_ready);
        }
        other_tx.send(()).unwrap();
    });
    let independent = other_rx.recv_timeout(BUDGET);
    release.send(()).unwrap();
    blocked.join().unwrap().unwrap();
    assert!(
        independent.is_ok(),
        "other object and root must finish before releasing the stream"
    );
    same_rx.recv_timeout(BUDGET).unwrap().unwrap();
    next_rx.recv_timeout(BUDGET).unwrap().unwrap();
    same.join().unwrap();
    next.join().unwrap();
    other.join().unwrap();
    assert!(
        fixture
            .publisher()
            .resume(root, operation)
            .unwrap()
            .media_ready
    );
}

#[test]
fn reversed_batches_deduplicate_locks_and_hold_them_through_finish() {
    let fixture = Fixture::new();
    let root = fixture.root;
    let first_object = ObjectKey::Song(SongId::new());
    let first = fixture.prepare(root, first_object);
    let second = fixture.prepare(root, ObjectKey::Song(SongId::new()));
    let publisher = fixture.publisher();
    for operation in [first, second] {
        publisher
            .stage(root, operation, 0, &mut Cursor::new(BYTES))
            .unwrap();
    }
    let (gate, entered, release) = gate();
    *fixture.journal.finish_gate.lock().unwrap() = Some(gate);
    let start = Arc::new(Barrier::new(3));
    let (finished_tx, finished_rx) = mpsc::channel();
    let workers: Vec<_> = [[first, second, first], [second, first, second]]
        .into_iter()
        .map(|operations| {
            let publisher = fixture.publisher();
            let start = start.clone();
            let finished = finished_tx.clone();
            thread::spawn(move || {
                start.wait();
                let result = publisher.resume_batch(root, &operations);
                finished.send(result).unwrap();
            })
        })
        .collect();
    start.wait();
    entered
        .recv_timeout(BUDGET)
        .expect("batch reached finish transaction");
    let publisher = fixture.publisher();
    let (same_tx, same_rx) = mpsc::channel();
    let same = thread::spawn(move || {
        same_tx.send(publisher.resume(root, first)).unwrap();
    });
    assert!(
        same_rx.recv_timeout(Duration::from_millis(100)).is_err(),
        "object lock must cover finish_batch"
    );
    let publisher = fixture.publisher();
    let (other_tx, other_rx) = mpsc::channel();
    let other = thread::spawn(move || {
        let operation = prepare(&publisher, root, ObjectKey::Song(SongId::new()));
        publisher
            .stage(root, operation, 0, &mut Cursor::new(BYTES))
            .unwrap();
        other_tx.send(publisher.resume(root, operation)).unwrap();
    });
    let independent = other_rx.recv_timeout(BUDGET);
    release.send(()).unwrap();
    assert!(
        independent.unwrap().unwrap().media_ready,
        "unrelated publication must finish while batch persistence is blocked"
    );
    for _ in 0..2 {
        let results = finished_rx
            .recv_timeout(BUDGET)
            .expect("reversed batches must not deadlock")
            .unwrap();
        assert_eq!(results.len(), 3);
        assert!(results
            .into_iter()
            .all(|(_, outcome)| outcome.unwrap().media_ready));
    }
    assert!(same_rx.recv_timeout(BUDGET).unwrap().unwrap().media_ready);
    for worker in workers {
        worker.join().unwrap();
    }
    same.join().unwrap();
    other.join().unwrap();
}

#[test]
fn an_intent_replaced_between_identity_read_and_lock_is_rejected_before_io() {
    for mode in 0..3 {
        let fixture = Fixture::new();
        let root = fixture.root;
        let operation = fixture.prepare(root, ObjectKey::Song(SongId::new()));
        let mut replacement = fixture.journal.load(root, operation).unwrap();
        replacement.object = ObjectKey::Song(SongId::new());
        *fixture.journal.replacement.lock().unwrap() = Some(replacement);
        let publisher = fixture.publisher();
        let error = match mode {
            0 => publisher
                .stage(root, operation, 0, &mut Cursor::new(BYTES))
                .unwrap_err(),
            1 => publisher.resume(root, operation).unwrap_err(),
            _ => publisher
                .resume_batch(root, &[operation])
                .unwrap()
                .pop()
                .unwrap()
                .1
                .unwrap_err(),
        };
        assert_eq!(error.code(), "conflict");
        assert_eq!(
            fixture.fs.staged_count(),
            0,
            "replaced identity cannot stage bytes"
        );
        assert!(!fixture.journal.load(root, operation).unwrap().completed);
    }
}
