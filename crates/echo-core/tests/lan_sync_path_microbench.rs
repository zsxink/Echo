//! Repeatable path-resolution microbenchmarks for the LAN sync performance
//! baseline. This is measurement-only test code: it is never compiled into a
//! product target, never opens a user library, and only touches a private
//! temporary directory.
//!
//! Run with:
//!
//! ```text
//! cargo test -p echo-core --test lan_sync_path_microbench --release -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Every operation is measured 2,000 times (override with
//! `ECHO_SYNC_PERF_ITERATIONS`). The JSON rows are the raw evidence the
//! baseline report consumes.

// The benchmark reports microsecond rates from integer counters; f64 has
// ample range for these measurement magnitudes.
#![allow(clippy::cast_precision_loss)]

use echo_core::domain::ids::{LibraryRootId, RelativeMediaPath};
use echo_core::infrastructure::filesystem::RootRegistry;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MARKER: &str = "ECHO_SYNC_PERF ";

struct Sample {
    op: &'static str,
    iterations: usize,
    elapsed: Vec<Duration>,
}

impl Sample {
    fn new(op: &'static str, iterations: usize) -> Self {
        Self {
            op,
            iterations,
            elapsed: Vec::with_capacity(iterations),
        }
    }

    fn run(mut self, mut operation: impl FnMut()) -> serde_json::Value {
        for _ in 0..self.iterations {
            let start = Instant::now();
            operation();
            self.elapsed.push(start.elapsed());
        }
        distribution(self.op, &self.elapsed)
    }
}

fn distribution(op: &str, samples: &[Duration]) -> serde_json::Value {
    let mut milliseconds: Vec<_> = samples
        .iter()
        .map(|sample| sample.as_secs_f64() * 1_000.0)
        .collect();
    milliseconds.sort_by(f64::total_cmp);
    let percentile = |percentage: usize| {
        let index = (milliseconds.len() * percentage).div_ceil(100) - 1;
        milliseconds[index]
    };
    let mean = milliseconds.iter().sum::<f64>() / milliseconds.len() as f64;
    serde_json::json!({
        "op": op,
        "samples": milliseconds.len(),
        "min_ms": milliseconds[0],
        "p50_ms": percentile(50),
        "p95_ms": percentile(95),
        "max_ms": milliseconds[milliseconds.len() - 1],
        "mean_ms": mean,
    })
}

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name).map_or(default, |value| {
        value.parse().unwrap_or_else(|_| panic!("invalid {name}"))
    })
}

fn prepare(root: &Path) -> PathBuf {
    for relative in [
        "media/artist-000/song-00000.flac",
        "media/artist-000/album-00/disc-0/song-00001.flac",
        "media/artist-001/song-00002.flac",
        "media/artist-001/album-01/disc-1/song-00003.flac",
    ] {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("fixture parent")).unwrap();
        std::fs::write(&path, b"fixture bytes").unwrap();
    }
    root.to_path_buf()
}

fn main_fixture() -> (tempfile::TempDir, RootRegistry, LibraryRootId, PathBuf) {
    let directory = tempfile::tempdir().expect("private microbench directory");
    let root_path = directory.path().join("library");
    std::fs::create_dir_all(&root_path).unwrap();
    let root_path = prepare(&root_path);
    let registry = RootRegistry::new();
    let root = LibraryRootId::new();
    registry.register(root, &root_path);
    (directory, registry, root, root_path)
}

#[test]
#[ignore = "manual filesystem microbenchmark; run explicitly with --ignored"]
fn path_resolution_microbench() {
    let iterations = setting("ECHO_SYNC_PERF_ITERATIONS", 2_000);
    assert!(iterations > 0, "iteration count must be positive");
    let (_directory, registry, root, root_path) = main_fixture();
    let three = root_path.join("media/artist-000/song-00000.flac");
    let five = root_path.join("media/artist-000/album-00/disc-0/song-00001.flac");
    let three_relative = RelativeMediaPath::new("media/artist-000/song-00000.flac").unwrap();
    let five_relative =
        RelativeMediaPath::new("media/artist-000/album-00/disc-0/song-00001.flac").unwrap();

    // Warm the OS path cache the same way a running application would before
    // a measurement; each operation is still repeated from a distinct call.
    for _ in 0..64 {
        let _ = std::fs::symlink_metadata(&three);
        let _ = std::fs::canonicalize(&three);
        let _ = std::fs::metadata(&three);
        let _ = std::fs::File::open(&three);
        let _ = registry.resolve_relative(root, &three_relative);
        let _ = registry.resolve_relative(root, &five_relative);
    }

    let rows = vec![
        Sample::new("symlink_metadata", iterations).run(|| {
            std::fs::symlink_metadata(&three).expect("fixture file metadata");
        }),
        Sample::new("canonicalize", iterations).run(|| {
            std::fs::canonicalize(&three).expect("fixture canonical path");
        }),
        Sample::new("metadata", iterations).run(|| {
            std::fs::metadata(&three).expect("fixture file metadata");
        }),
        Sample::new("file_open", iterations).run(|| {
            std::fs::File::open(&three).expect("fixture file open");
        }),
        Sample::new("resolve_relative_3_level", iterations).run(|| {
            registry
                .resolve_relative(root, &three_relative)
                .expect("3-level relative path");
        }),
        Sample::new("resolve_relative_5_level", iterations).run(|| {
            registry
                .resolve_relative(root, &five_relative)
                .expect("5-level relative path");
        }),
    ];
    println!(
        "{MARKER}{}",
        serde_json::json!({
            "scenario": "S8",
            "platform": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "iterations": iterations,
            "rows": rows,
        })
    );
    // Keep the compiler from eliding the file path construction; the measured
    // operations already force the filesystem calls.
    assert!(three.exists() && five.exists());
}
