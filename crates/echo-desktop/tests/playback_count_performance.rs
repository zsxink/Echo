//! Playback-count reporting baseline: one live play vs a merged retry batch.
//!
//! Measurement-only integration test. It builds a private synthetic library in
//! a temp directory and never touches a user library or real media.

// The benchmark reports rates from integer counters; f64 has ample range for
// these measurement magnitudes.
#![allow(clippy::cast_precision_loss)]

use echo_core::application::ports::{ControlPlanePort, LibraryProjectionPort};
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::ids::{LibraryRootId, PlaybackSessionId, Revision, SongId};
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::{
    HybridLogicalClock, LibraryId, LibraryManifest, LibraryRelativePath, PortableRecord,
    PortableRecordEnvelope, SongRecord,
};
use echo_core::infrastructure::filesystem::RootControlPlane;
use echo_desktop::player::recording::PlaybackRecorder;
use echo_desktop::runtime::player::CorePlaybackRecorder;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MARKER: &str = "ECHO_SYNC_PERF ";

struct Fixture {
    _directory: tempfile::TempDir,
    routed: echo_desktop::runtime::app::RoutedRuntime,
    root: LibraryRootId,
    songs: Vec<SongId>,
}

impl Fixture {
    fn new() -> Self {
        use echo_core::application::ports::LibraryRepository;

        let directory = tempfile::tempdir().unwrap();
        let routed = echo_desktop::runtime::app::assemble(
            &directory.path().join("local.db"),
            &directory.path().join("covers"),
        )
        .unwrap();
        let root = LibraryRootId::new();
        let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
        let path = directory.path().join("library");
        std::fs::create_dir(&path).unwrap();
        routed.registry.register(root, &path);
        LibraryRepository::upsert(
            routed.database.as_ref(),
            &LibraryRoot::new(root, path, true, true),
        )
        .unwrap();
        routed
            .deps
            .control
            .write_manifest(root, &LibraryManifest::new(library, "playback baseline"))
            .unwrap();
        let songs: Vec<SongId> = (0..64).map(|_| SongId::new()).collect();
        let records: Vec<_> = songs
            .iter()
            .enumerate()
            .map(|(index, song)| {
                PortableRecord::Song(SongRecord {
                    song_uuid: song.as_uuid(),
                    media_path: LibraryRelativePath::new(&format!(
                        "media/playback-{index:02}.flac"
                    ))
                    .unwrap(),
                    content_hash: format!("{index:064x}"),
                    added_at: 123 + index as u64,
                    title: Some(format!("Playback baseline {index:02}")),
                    artist: None,
                    album: None,
                    revision: Revision::from_u64(1),
                    hlc: HybridLogicalClock::new(
                        1,
                        u32::try_from(index).expect("fixture index fits u32"),
                    ),
                    updated_by_device_id: routed.deps.device_id.current_device_id(),
                })
            })
            .map(|record| PortableRecordEnvelope::new(record, None).unwrap())
            .collect();
        let durability = routed.deps.control.durability().unwrap();
        durability
            .commit(
                root,
                &LibraryBatch::new(uuid::Uuid::new_v4(), library, ChangeOrigin::Scan, records),
            )
            .unwrap();
        routed
            .database
            .project_library_commits(root, &durability.recover(root).unwrap())
            .unwrap();
        Self {
            _directory: directory,
            routed,
            root,
            songs,
        }
    }

    fn recorder(&self, control: Arc<dyn ControlPlanePort>) -> CorePlaybackRecorder {
        CorePlaybackRecorder::new(
            self.routed.database.clone(),
            control,
            self.routed.deps.device_id.clone(),
            self.routed.deps.roots.clone(),
            self.routed.deps.activity.clone(),
        )
    }

    fn count(&self, song: SongId) -> u64 {
        use echo_core::application::ports::SongRepository;
        SongRepository::by_id(self.routed.database.as_ref(), song)
            .unwrap()
            .unwrap()
            .play_count()
            .as_u64()
    }
}

fn distribution(samples: &[Duration]) -> serde_json::Value {
    let mut values: Vec<f64> = samples
        .iter()
        .map(|sample| sample.as_secs_f64() * 1_000.0)
        .collect();
    values.sort_by(f64::total_cmp);
    let percentile = |percentage: usize| {
        let index = (values.len() * percentage).div_ceil(100) - 1;
        values[index]
    };
    serde_json::json!({
        "samples": values.len(),
        "min_ms": values[0],
        "p50_ms": percentile(50),
        "p95_ms": percentile(95),
        "max_ms": values[values.len() - 1],
        "mean_ms": values.iter().sum::<f64>() / values.len() as f64,
    })
}

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name).map_or(default, |value| {
        value.parse().unwrap_or_else(|_| panic!("invalid {name}"))
    })
}

#[test]
#[ignore = "manual LAN sync baseline measurement"]
#[allow(clippy::too_many_lines)]
fn playback_count_benchmark() {
    let single_samples = setting("ECHO_SYNC_PERF_SAMPLES", 10).max(1);
    let batch_items = setting("ECHO_SYNC_PERF_PLAYBACK_BATCH", 16).max(2);
    let fixture = Fixture::new();
    let control = fixture.routed.deps.control.clone();
    let recorder = fixture.recorder(control);
    let song = fixture.songs[0];

    let mut single = Vec::with_capacity(single_samples);
    let mut single_transactions = Vec::with_capacity(single_samples);
    for _ in 0..single_samples {
        let session = PlaybackSessionId::new();
        let head_before = fixture
            .routed
            .deps
            .control
            .durability()
            .unwrap()
            .persisted_head_sequence(fixture.root)
            .unwrap()
            .unwrap_or(0);
        let started = Instant::now();
        let counted = recorder.record(session, song).unwrap();
        single.push(started.elapsed());
        assert!(counted);
        let head_after = fixture
            .routed
            .deps
            .control
            .durability()
            .unwrap()
            .persisted_head_sequence(fixture.root)
            .unwrap()
            .unwrap_or(0);
        single_transactions.push(head_after.saturating_sub(head_before));
    }
    let count_after_single = fixture.count(song);

    // A merged retry batch: force `batch_items` records to fail before the
    // directory commit, then release the hook and let one `retry_pending` call
    // drain the queue.
    let failed = Arc::new(AtomicBool::new(true));
    let hook_failed = Arc::clone(&failed);
    let failed_commits = Arc::new(AtomicUsize::new(0));
    let hook_count = Arc::clone(&failed_commits);
    let failing_control = Arc::new(
        RootControlPlane::new(fixture.routed.registry.clone()).with_commit_hook(move |phase, _| {
            if phase == "prepared" && hook_failed.load(Ordering::SeqCst) {
                hook_count.fetch_add(1, Ordering::SeqCst);
                return Err(echo_core::error::Error::unavailable(
                    "playback directory",
                    "injected unavailable resource",
                ));
            }
            Ok(())
        }),
    );
    fixture
        .routed
        .database
        .configure_library_control(failing_control.clone());
    let retry_recorder = fixture.recorder(failing_control);
    for index in 0..batch_items {
        assert!(retry_recorder
            .record(
                PlaybackSessionId::new(),
                fixture.songs[index % fixture.songs.len()]
            )
            .is_err());
    }
    assert_eq!(
        retry_recorder.retry_status(fixture.root).unwrap().len(),
        batch_items,
        "every failed live report must remain pending"
    );
    failed.store(false, Ordering::SeqCst);
    let head_before = fixture
        .routed
        .deps
        .control
        .durability()
        .unwrap()
        .persisted_head_sequence(fixture.root)
        .unwrap()
        .unwrap_or(0);
    let started = Instant::now();
    retry_recorder.retry_pending().unwrap();
    let batch_wall = started.elapsed();
    let head_after = fixture
        .routed
        .deps
        .control
        .durability()
        .unwrap()
        .persisted_head_sequence(fixture.root)
        .unwrap()
        .unwrap_or(0);
    let count_after_batch: u64 = fixture
        .songs
        .iter()
        .take(batch_items)
        .map(|song| fixture.count(*song))
        .sum();
    let pending_after = retry_recorder.retry_status(fixture.root).unwrap().len();
    // A later retry pass is throttled for one second; measure whether the first
    // merged pass already drained everything.
    std::thread::sleep(Duration::from_millis(1_100));
    let second_started = Instant::now();
    retry_recorder.retry_pending().unwrap();
    let second_pass = second_started.elapsed();
    let count_after_second: u64 = fixture
        .songs
        .iter()
        .take(batch_items)
        .map(|song| fixture.count(*song))
        .sum();
    let pending_after_second = retry_recorder.retry_status(fixture.root).unwrap().len();

    println!(
        "{MARKER}{}",
        serde_json::json!({
            "scenario": "S7",
            "platform": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "single_record": distribution(&single),
            "single_transactions_written": single_transactions,
            "single_play_count_delta": count_after_single,
            "retry_batch": {
                "items": batch_items,
                "injected_failed_commits": failed_commits.load(Ordering::SeqCst),
                "wall_ms": batch_wall.as_secs_f64() * 1_000.0,
                "per_item_ms": batch_wall.as_secs_f64() * 1_000.0 / batch_items as f64,
                "durable_transactions_written": head_after.saturating_sub(head_before),
                "play_count_delta": count_after_batch.saturating_sub(count_after_single),
                "pending_after": pending_after,
                "second_pass_ms": second_pass.as_secs_f64() * 1_000.0,
                "play_count_delta_after_second_pass": count_after_second.saturating_sub(count_after_batch),
                "pending_after_second_pass": pending_after_second,
            },
        })
    );
}
