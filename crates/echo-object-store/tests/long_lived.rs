//! Explicit, isolated T20 integration measurement. No ambient cloud credentials.
#[path = "long_lived/measure.rs"]
mod measure;
#[path = "long_lived/receipts.rs"]
mod receipts;
#[path = "support/rustfs.rs"]
mod rustfs;
#[path = "long_lived/workload.rs"]
mod workload;

use echo_core::application::object_store::{
    batching::{BatchEvent, BatchWindow, Dispatch},
    maintenance::{Cleanup, CleanupOptions, CleanupSelection, StopReason},
    Catalog,
};
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_object_store::S3Client;
use measure::{sample, Metrics};
use receipts::Journal;
use serde_json::json;
use std::{
    env,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
use workload::Workload;

fn isolated() -> (S3Client, S3Client, String) {
    let config = rustfs::TestEnvironment::load();
    let origin = config.origin();
    let port = origin
        .strip_prefix("https://127.0.0.1:")
        .expect("T20 requires isolated loopback RustFS");
    assert!(port.parse::<u16>().is_ok_and(|p| p > 0));
    let prefix = format!("t20-{}", Uuid::new_v4());
    let (mut writer, admin) = config.clients(&prefix);
    if let Some(key) = writer.verify_conditions().unwrap().residual {
        let meta = admin.head_object(&key).unwrap();
        admin.delete_object(&key, &meta.token).unwrap();
    }
    (writer, admin, prefix)
}

struct Trial {
    writer: S3Client,
    admin: S3Client,
    metrics: Metrics,
    journal: Journal,
    data: Workload,
    catalog: Catalog,
    target: usize,
    window: BatchWindow,
}

impl Trial {
    fn edit(&mut self, number: u64) {
        let start = Duration::from_secs(number);
        let intent = self.data.edit(number);
        let event = if number.is_multiple_of(3) {
            BatchEvent::SavedPlays(1)
        } else {
            BatchEvent::SavedEdit
        };
        if let Dispatch::Schedule(at) = self.window.on_event(event, start) {
            assert!(at < start + Duration::from_secs(1));
            assert_eq!(
                self.window.on_event(BatchEvent::Deadline, at),
                Dispatch::Flush
            );
        } else {
            assert_eq!(
                self.window.on_event(BatchEvent::Sync, start),
                Dispatch::Flush
            );
        }
        let head = &self.catalog.snapshot().head;
        assert_eq!(head.version, number + 1);
        let next = workload::next(head, number, &intent);
        let plan = self
            .catalog
            .prepare_with_target(
                &self.writer,
                next,
                [intent.local.clone().into()],
                self.target,
            )
            .unwrap();
        assert_eq!(plan.retired().len(), 2);
        for page in plan.retired() {
            if head.indexes.iter().any(|index| &index.page == page) {
                self.metrics.old_indexes += page.byte_len as u64;
            } else {
                self.metrics.retired += page.byte_len as u64;
            }
            self.metrics.retired_count += 1;
        }
        plan.publish(&mut self.catalog, &self.writer).unwrap();
        let snapshot = self.catalog.snapshot();
        assert_eq!(snapshot.head.version, number + 2);
        assert_eq!(snapshot.head.receipts[0].batch_id, number + 1);
        self.journal.append(number, snapshot, &intent);
    }

    fn run(&mut self, commits: u64) {
        let mut count = 0;
        while count < commits {
            let end = (count + 1000).min(commits);
            let before = sample();
            let start = Instant::now();
            for n in count + 1..=end {
                self.edit(n);
            }
            let elapsed = start.elapsed().as_millis();
            let after = sample();
            let digest = self.data.check(&self.writer, &self.catalog);
            let space = self
                .metrics
                .snapshot(&self.admin, &self.catalog, &self.journal);
            self.metrics.save(&json!({
                "phase":"edit", "count":end, "root_version":self.catalog.snapshot().head.version,
                "digest":digest,"space":space, "before":before, "after":after,"wall_ms":elapsed,
            }));
            println!(
                "T20 {} KiB: {end}/{commits}, {elapsed} ms",
                self.target / 1024
            );
            count = end;
        }
    }

    fn cleanup(&mut self, commits: u64) {
        let options = CleanupOptions::new(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        )
        .with_batch_size(1024);
        let maintenance = Cleanup {
            version: &self.writer,
            store: &self.admin,
            options: &options,
        };
        let before = sample();
        let start = Instant::now();
        let preview = maintenance.preview().unwrap();
        assert!(
            preview.complete,
            "maintenance preflight: {:?}",
            preview.failure
        );
        assert_eq!(preview.candidates.len(), self.metrics.retired_count);
        assert_eq!(
            preview.logical_release().bytes,
            self.metrics.retired + self.metrics.old_indexes
        );
        let result = maintenance
            .confirm(&preview, &CleanupSelection::AllReclaimable)
            .unwrap();
        assert_eq!(result.stop, StopReason::Completed);
        assert!(result.released && !result.recovery_required);
        assert_eq!(result.issued.len(), self.metrics.retired_count);
        let elapsed = start.elapsed().as_millis();
        let after = sample();
        let post = maintenance.preview().unwrap();
        assert!(post.complete && post.candidates.is_empty());
        assert_eq!(post.unknown.bytes, 0);
        self.catalog = Catalog::load(&self.writer).unwrap();
        let digest = self.data.check(&self.writer, &self.catalog);
        self.journal.verify(commits);
        self.metrics.old_indexes = 0;
        self.metrics.retired = 0;
        self.metrics.retired_count = 0;
        let space = self
            .metrics
            .snapshot(&self.admin, &self.catalog, &self.journal);
        self.metrics.save(&json!({
            "phase":"maintenance","count":commits, "digest":digest, "space":space,
            "before":before,"after":after,"wall_ms":elapsed,"deleted":result.issued.len(),
            "reclaimed_logical_bytes":preview.logical_release().bytes, "protected":preview.protected.bytes,
            "unknown":preview.unknown.bytes,"effective_before":preview.effective.bytes,
            "effective_after":post.effective.bytes,"receipts_replayed":commits,
        }));
    }
}

#[test]
#[ignore = "T20: dedicated local RustFS, access counters, explicit test credentials"]
fn long_lived() {
    let commits = env::var("ECHO_T20_COMMITS")
        .unwrap()
        .parse::<u64>()
        .unwrap();
    let kib = env::var("ECHO_T20_KIB").unwrap().parse::<usize>().unwrap();
    assert!(matches!(kib, 32 | 64 | 128 | 256) && commits > 0);
    let (writer, admin, prefix) = isolated();
    let metrics = Metrics::new(&prefix);
    let journal = Journal::new(metrics.output.with_extension("receipts"));
    let target = kib * 1024;
    let (data, catalog) = Workload::seed(&writer, target);
    let space = metrics.snapshot(&admin, &catalog, &journal);
    metrics.save(
        &json!({"phase":"seed","space":space,"count":0,"prefix":prefix,"kib":kib,
        "digest":data.check(&writer,&catalog)}),
    );
    let mut trial = Trial {
        writer,
        admin,
        metrics,
        journal,
        target,
        data,
        catalog,
        window: BatchWindow::default(),
    };
    trial.run(commits);
    trial.cleanup(commits);
}
