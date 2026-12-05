//! Repeatable directory-durability performance baseline for LAN sync.
//!
//! The fixture is a synthetic library built through the real
//! `RootControlPlane` directory-durability port. Measurements always run on a
//! copy of that synthetic tree, never on a user library. This is measurement
//! test code only.
//!
//! Run with:
//!
//! ```text
//! ECHO_SYNC_PERF_COMMITS=142 ECHO_SYNC_PERF_RECORDS=10 \
//!   cargo test -p echo-core --test lan_sync_durability_performance --release \
//!   -- --ignored --nocapture --test-threads=1
//! ```

// The baseline reports rates from integer counters; f64 has ample range for
// these measurement magnitudes.
#![allow(clippy::cast_precision_loss)]

use echo_core::application::ports::{
    ControlPlanePort, LibraryDurabilityPort, LibraryWriteSessionPort, ProjectionReplayMode,
};
use echo_core::domain::ids::{LibraryRootId, Revision};
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::{
    DeviceId, HybridLogicalClock, LibraryId, LibraryManifest, LibraryRelativePath, PortableRecord,
    PortableRecordEnvelope, SongRecord,
};
use echo_core::infrastructure::filesystem::{RootControlPlane, RootRegistry};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MARKER: &str = "ECHO_SYNC_PERF ";

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name).map_or(default, |value| {
        value.parse().unwrap_or_else(|_| panic!("invalid {name}"))
    })
}

struct Fixture {
    _directory: tempfile::TempDir,
    control: RootControlPlane,
    root: LibraryRootId,
    path: PathBuf,
    commits: usize,
    records: usize,
}

fn seed_records(
    offset: usize,
    count: usize,
    device: DeviceId,
    record_pad_bytes: usize,
) -> Vec<PortableRecordEnvelope> {
    (0..count)
        .map(|index| {
            let serial = offset + index;
            let song = uuid::Uuid::new_v4();
            let title = if record_pad_bytes == 0 {
                format!("Fixture Song {serial:05}")
            } else {
                format!("Fixture Song {serial:05} {}", "x".repeat(record_pad_bytes))
            };
            PortableRecordEnvelope::new(
                PortableRecord::Song(SongRecord {
                    song_uuid: song,
                    revision: Revision::INITIAL,
                    updated_by_device_id: device,
                    hlc: HybridLogicalClock::new(
                        1_700_000_000,
                        u32::try_from(serial).expect("fixture serial fits u32"),
                    ),
                    media_path: LibraryRelativePath::new(&format!(
                        "media/artist-{:03}/song-{serial:05}.flac",
                        serial % 100
                    ))
                    .expect("fixture media path"),
                    content_hash: format!("{serial:064x}"),
                    added_at: 1_700_000_000_000 + serial as u64,
                    title: Some(title),
                    artist: Some(format!("Fixture Artist {:03}", serial % 100)),
                    album: Some(format!("Fixture Album {:03}", serial % 200)),
                }),
                None,
            )
            .expect("valid portable song")
        })
        .collect()
}

fn fixture(
    commits: usize,
    records_per_commit: usize,
    record_pad_bytes: usize,
    materialize: bool,
) -> Fixture {
    assert!(commits > 0 && records_per_commit > 0);
    let directory = tempfile::tempdir().expect("private durability fixture");
    let path = directory.path().join("library");
    std::fs::create_dir_all(path.join("echo/tmp")).unwrap();
    std::fs::create_dir_all(path.join("media")).unwrap();
    let registry = RootRegistry::new();
    let root = LibraryRootId::new();
    registry.register(root, &path);
    let control = RootControlPlane::new(registry);
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    control
        .write_manifest(
            root,
            &LibraryManifest::new(library, "LAN sync durability baseline"),
        )
        .expect("fixture manifest");
    let device = DeviceId::new();
    for commit in 0..commits {
        let records = seed_records(
            commit * records_per_commit,
            records_per_commit,
            device,
            record_pad_bytes,
        );
        // A write session is one-shot by contract; a rejected or completed
        // publication requires a fresh guarded session.
        let mut session = control
            .begin_write(root)
            .expect("begin fixture write session")
            .expect("directory adapter exposes a write session");
        session
            .commit(&LibraryBatch::new(
                uuid::Uuid::new_v4(),
                library,
                ChangeOrigin::Scan,
                records,
            ))
            .unwrap_or_else(|error| panic!("fixture commit {commit}: {error}"));
    }
    if materialize {
        control
            .replay_projection(root, ProjectionReplayMode::Materialize)
            .expect("materialize fixture records");
    }
    Fixture {
        _directory: directory,
        control,
        root,
        path,
        commits,
        records: commits * records_per_commit,
    }
}

fn copy_tree(source: &Path, destination: &Path) {
    std::fs::create_dir_all(destination).unwrap();
    for entry in std::fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let target = destination.join(entry.file_name());
        let file_type = entry.file_type().unwrap();
        if file_type.is_dir() {
            copy_tree(&entry.path(), &target);
        } else if file_type.is_file() {
            std::fs::copy(entry.path(), target).unwrap();
        } else {
            panic!(
                "fixture copy refuses non-file entry {}",
                entry.path().display()
            );
        }
    }
}

struct TreeStats {
    files: usize,
    bytes: u64,
    transactions: usize,
}

fn tree_stats(root: &Path) -> TreeStats {
    fn walk(path: &Path, files: &mut usize, bytes: &mut u64) {
        for entry in std::fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let metadata = entry.metadata().unwrap();
            if metadata.is_dir() {
                walk(&entry.path(), files, bytes);
            } else if metadata.is_file() {
                *files += 1;
                *bytes += metadata.len();
            }
        }
    }
    let mut files = 0;
    let mut bytes = 0;
    walk(&root.join("echo"), &mut files, &mut bytes);
    let transactions = std::fs::read_dir(root.join("echo/transactions"))
        .map_or(0, |entries| entries.filter_map(Result::ok).count());
    TreeStats {
        files,
        bytes,
        transactions,
    }
}

fn distribution(samples: &[Duration]) -> serde_json::Value {
    let mut milliseconds: Vec<_> = samples
        .iter()
        .map(|sample| sample.as_secs_f64() * 1_000.0)
        .collect();
    milliseconds.sort_by(f64::total_cmp);
    let percentile = |percentage: usize| {
        let index = (milliseconds.len() * percentage).div_ceil(100) - 1;
        milliseconds[index]
    };
    serde_json::json!({
        "samples": milliseconds.len(),
        "min_ms": milliseconds[0],
        "p50_ms": percentile(50),
        "p95_ms": percentile(95),
        "max_ms": milliseconds[milliseconds.len() - 1],
        "mean_ms": milliseconds.iter().sum::<f64>() / milliseconds.len() as f64,
    })
}

fn measure_fresh(
    label: &str,
    fixture_path: &Path,
    root: LibraryRootId,
    samples: usize,
    operation: impl Fn(&RootControlPlane) -> Duration,
) -> serde_json::Value {
    let mut elapsed = Vec::with_capacity(samples);
    for _ in 0..samples {
        // Every sample starts from an identical copy of the durable tree, so
        // recovery side effects (materialization, checkpoint repair) cannot
        // leak into the next sample.
        let copy = tempfile::tempdir().expect("measurement copy");
        let copied_path = copy.path().join("library");
        copy_tree(fixture_path, &copied_path);
        let registry = RootRegistry::new();
        registry.register(root, &copied_path);
        let control = RootControlPlane::new(registry);
        elapsed.push(operation(&control));
    }
    serde_json::json!({
        "operation": label,
        "distribution": distribution(&elapsed),
    })
}

/// Strict recovery over an already-materialized tree: isolate byte auditing
/// from the one-time cost of writing the journal suffix into `echo/records`.
/// The template is materialized once outside the samples; every sample then
/// starts from a fresh copy of that tree.
fn measure_warm_strict(
    fixture_path: &Path,
    root: LibraryRootId,
    samples: usize,
) -> (serde_json::Value, TreeStats) {
    let materialized = tempfile::tempdir().expect("materialized template");
    let materialized_path = materialized.path().join("library");
    copy_tree(fixture_path, &materialized_path);
    let registry = RootRegistry::new();
    registry.register(root, &materialized_path);
    RootControlPlane::new(registry)
        .recover(root)
        .expect("materialize template");
    let stats = tree_stats(&materialized_path);
    let mut elapsed = Vec::with_capacity(samples);
    for _ in 0..samples {
        let copy = tempfile::tempdir().expect("warm strict copy");
        let copied_path = copy.path().join("library");
        copy_tree(&materialized_path, &copied_path);
        let registry = RootRegistry::new();
        registry.register(root, &copied_path);
        let control = RootControlPlane::new(registry);
        let start = Instant::now();
        let replay = control.recover(root).expect("warm strict recovery");
        assert!(replay.head().is_some());
        elapsed.push(start.elapsed());
    }
    (
        serde_json::json!({
            "operation": "strict_recover_materialized",
            "distribution": distribution(&elapsed),
        }),
        stats,
    )
}

#[test]
#[ignore = "manual LAN sync durability benchmark; run explicitly with --ignored"]
fn durability_recovery_benchmark() {
    let commits = setting("ECHO_SYNC_PERF_COMMITS", 142);
    let records_per_commit = setting("ECHO_SYNC_PERF_RECORDS", 10);
    let samples = setting("ECHO_SYNC_PERF_SAMPLES", 3).max(1);
    let materialized = std::env::var("ECHO_SYNC_PERF_MATERIALIZE").is_ok_and(|v| v == "1");
    let record_pad_bytes = setting("ECHO_SYNC_PERF_RECORD_PAD_BYTES", 0);
    let label = std::env::var("ECHO_SYNC_PERF_SCALE")
        .unwrap_or_else(|_| format!("{commits}x{records_per_commit}"));
    // Expensive at large scales: allow rerunning one operation without paying
    // for the others. Comma-separated: strict,read_only,materialize,warm_strict.
    let only = std::env::var("ECHO_SYNC_PERF_ONLY").unwrap_or_default();
    let want = |name: &str| only.is_empty() || only.split(',').any(|value| value.trim() == name);
    let fixture = fixture(commits, records_per_commit, record_pad_bytes, materialized);
    let original = tree_stats(&fixture.path);

    let mut measurements = Vec::new();
    if want("strict") {
        measurements.push(measure_fresh(
            "strict_recover",
            &fixture.path,
            fixture.root,
            samples,
            |control| {
                let start = Instant::now();
                let replay = control.recover(fixture.root).expect("strict recovery");
                assert!(replay.head().is_some());
                start.elapsed()
            },
        ));
    }
    if want("read_only") {
        measurements.push(measure_fresh(
            "projection_replay_read_only",
            &fixture.path,
            fixture.root,
            samples,
            |control| {
                let start = Instant::now();
                let replay = control
                    .replay_projection(fixture.root, ProjectionReplayMode::ReadOnly)
                    .expect("read-only projection replay");
                assert!(replay.head().is_some());
                start.elapsed()
            },
        ));
    }
    if want("materialize") {
        measurements.push(measure_fresh(
            "projection_replay_materialize",
            &fixture.path,
            fixture.root,
            samples,
            |control| {
                let start = Instant::now();
                let replay = control
                    .replay_projection(fixture.root, ProjectionReplayMode::Materialize)
                    .expect("incremental projection replay");
                assert!(replay.head().is_some());
                start.elapsed()
            },
        ));
    }
    // Warm strict is opt-in: it repeats strict recovery over an already
    // materialized tree, so a default run stays focused on the cold path.
    let warm_strict = only.split(',').any(|value| value.trim() == "warm_strict");
    let materialized_tree = if warm_strict {
        let (warm_strict, materialized_tree) =
            measure_warm_strict(&fixture.path, fixture.root, samples);
        measurements.push(warm_strict);
        Some(materialized_tree)
    } else {
        None
    };
    // Read persisted head without replay to prove the fixture's operation count.
    let head = fixture
        .control
        .persisted_head_sequence(fixture.root)
        .expect("persisted fixture head");
    println!(
        "{MARKER}{}",
        serde_json::json!({
            "scenario": "S3",
            "scale": label,
            "platform": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "commits": fixture.commits,
            "records": fixture.records,
            "record_pad_bytes": record_pad_bytes,
            "materialized_fixture": materialized,
            "only": only,
            "head_sequence": head,
            "tree": {"files": original.files, "bytes": original.bytes, "transaction_dirs": original.transactions},
            "materialized_tree": materialized_tree.map(|stats| serde_json::json!({
                "files": stats.files,
                "bytes": stats.bytes,
                "transaction_dirs": stats.transactions,
            })),
            "measurements": measurements,
        })
    );
}
