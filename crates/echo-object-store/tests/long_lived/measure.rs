//! Distinguish signed logical deltas, retained history, OS-allocated blocks
//! and process I/O. Neither logical deletes nor S3 lengths imply disk release.
use echo_core::application::{
    object_store::Catalog, ports::object_store::maintenance::MaintenanceStore,
};
use echo_object_store::S3Client;
use serde_json::{json, Value};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

pub fn sample() -> Value {
    let result = Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/verify/object-store-budget/sample-process.py"
        ))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "process sample failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

fn allocated(path: &Path) -> u64 {
    assert!(path.is_dir());
    let result = Command::new("du").arg("-sk").arg(path).output().unwrap();
    assert!(result.status.success());
    String::from_utf8(result.stdout)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse::<u64>()
        .unwrap()
        * 1024
}

pub struct Metrics {
    pub bucket: PathBuf,
    pub retired: u64,
    pub old_indexes: u64,
    pub retired_count: usize,
    pub output: PathBuf,
}

impl Metrics {
    pub fn new(prefix: &str) -> Self {
        let bucket = PathBuf::from(env::var("ECHO_T20_BUCKET_DIR").unwrap());
        assert!(bucket.ends_with("echo-sync-test") && bucket.is_dir());
        let output = PathBuf::from(env::var("ECHO_T20_OUT").unwrap());
        assert!(!output.exists());
        Self {
            bucket: bucket.join(prefix),
            retired: 0,
            old_indexes: 0,
            retired_count: 0,
            output,
        }
    }

    pub fn save(&self, row: &Value) {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.output)
            .unwrap();
        writeln!(file, "{row}").unwrap();
        file.sync_data().unwrap();
    }

    pub fn snapshot(
        &self,
        store: &S3Client,
        catalog: &Catalog,
        journal: &super::receipts::Journal,
    ) -> Value {
        let mut data = 0;
        let mut indexes = 0;
        let mut max_page = 0;
        let mut pages = 0;
        for index in &catalog.snapshot().head.indexes {
            indexes += index.page.byte_len;
            for range in &catalog.index(index.kind).unwrap().ranges {
                pages += 1;
                data += range.page.byte_len;
                max_page = max_page.max(range.page.byte_len);
            }
        }
        assert!(data + indexes <= 32 * 1024 * 1024);
        let versions = store.list_versions("").expect("bucket version measurement");
        let history = versions.versions.iter().filter(|v| !v.is_latest);
        let version_bytes = history.clone().map(|v| v.byte_len).sum::<u64>();
        json!({
            "live_page_bytes":data, "live_pages":pages, "max_page_bytes":max_page,
            "live_index_bytes":indexes, "old_page_bytes":self.retired, "old_index_bytes":self.old_indexes,
            "old_objects":self.retired_count, "local_receipt_bytes":journal.bytes,
            "bucket_history_bytes":version_bytes, "bucket_history_count":history.count(),
            "versioning":format!("{:?}",versions.state),
            "prefix_blocks_bytes":allocated(&self.bucket), "local_blocks_bytes":allocated(&journal.path),
        })
    }
}
