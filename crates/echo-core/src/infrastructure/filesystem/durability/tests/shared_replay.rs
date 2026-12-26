//! The whole-library replay is shared between the cache, the write session
//! and the concurrent cold readers instead of being copied for each of them.
use super::*;
use crate::application::ports::{
    LibraryDurabilityPort, LibraryWriteSessionPort, ProjectionReplayMode,
};

#[test]
fn a_cache_hit_hands_out_the_shared_replay_instead_of_a_copy() {
    let (_dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "shared");
    commit(&registry, root, &change).unwrap();

    let first = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    let second = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();

    assert_eq!(
        first, second,
        "the cached replay answers with the same facts"
    );
    assert!(
        Arc::ptr_eq(&first, &second),
        "a cache hit must share the cached replay instead of copying the library"
    );
}

#[test]
fn the_write_session_shares_the_cached_replay() {
    let (_dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "session");
    commit(&registry, root, &change).unwrap();

    let cached = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    let session = plane
        .begin_write(root)
        .unwrap()
        .expect("a write session for a registered root");
    assert!(
        Arc::ptr_eq(session.replay(), &cached),
        "the write session must share the cached replay instead of copying the library"
    );
}

#[test]
fn concurrent_cold_reads_build_the_replay_once() {
    const READERS: usize = 8;

    let (_dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "single-flight");
    commit(&registry, root, &change).unwrap();

    let plane = Arc::new(plane);
    let barrier = Arc::new(std::sync::Barrier::new(READERS));
    // The readers are spawned eagerly: `Iterator::map` is lazy, so a single
    // chain of `map(spawn).map(join)` would join the first reader before it
    // ever spawned the rest, and the barrier could never reach its count.
    let mut readers = Vec::new();
    for _ in 0..READERS {
        let plane = Arc::clone(&plane);
        let barrier = Arc::clone(&barrier);
        readers.push(std::thread::spawn(move || {
            barrier.wait();
            plane
                .replay_projection(root, ProjectionReplayMode::ReadOnly)
                .unwrap()
        }));
    }
    let mut replays = Vec::new();
    for reader in readers {
        replays.push(reader.join().unwrap());
    }

    assert_eq!(
        plane.replay_build_count(),
        1,
        "concurrent cold readers must share one build of the whole library"
    );
    for replay in &replays {
        assert!(
            Arc::ptr_eq(replay, &replays[0]),
            "every cold reader must receive the one shared build"
        );
    }
}
