//! The projection write request shares the caller's replay.
use super::*;
use crate::application::ports::LibraryProjectionPort;
use crate::application::ports::LibraryRepository;
use crate::domain::entities::LibraryRoot;
use crate::domain::library::durability::LibraryReplay;

fn database() -> (
    tempfile::TempDir,
    crate::infrastructure::sqlite::SqliteDatabase,
    LibraryRootId,
) {
    let directory = tempfile::tempdir().unwrap();
    let db = crate::infrastructure::sqlite::SqliteDatabase::open(
        directory.path().join("projection.sqlite"),
    )
    .unwrap();
    let root = LibraryRootId::new();
    LibraryRepository::upsert(
        &db,
        &LibraryRoot::new(root, directory.path().join("library"), true, true),
    )
    .unwrap();
    (directory, db, root)
}

#[test]
fn the_queued_projection_request_shares_the_callers_replay() {
    let (_directory, db, root) = database();
    let replay = Arc::new(LibraryReplay::default());

    // The writer is occupied, so the projection request waits in the queue.
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (occupied_now, waiting) = std::sync::mpsc::channel::<()>();
    let occupied = db.writer.clone();
    let worker = std::thread::spawn(move || {
        occupied.run(move |_| {
            occupied_now.send(()).unwrap();
            released.recv().unwrap();
            Ok(())
        })
    });
    // The writer runs the occupying action before the request is submitted.
    waiting.recv().unwrap();

    // The test only observes the replay weakly, so the handles it counts are
    // the ones the write request holds.
    let observer = Arc::downgrade(&replay);
    let queued = replay;
    let projector = std::thread::spawn(move || db.project_library_commits(root, &queued));

    // The queued request must hold a shared handle of the caller's replay. A
    // request that owned a private copy of the whole library would leave the
    // caller's handle alone.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while observer.strong_count() < 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let handles = observer.strong_count();

    release.send(()).unwrap();
    worker.join().unwrap().unwrap();
    let _ = projector.join().unwrap();

    assert!(
        handles >= 2,
        "the queued write request must share the caller's replay instead of copying the library"
    );
}
