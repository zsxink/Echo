//! Weak-network, source-change and whole-track recovery acceptance against
//! real `RustFS`. Proxy trials forward every request to `RustFS` and drop only
//! the response, so server state is genuinely committed before retry.
use super::harness::{
    active_uploads, object_absent, policy_for, read_checkpoint, resource, run_attempt,
    verify_remote, write_file, Attempt, Harness, TrialControl,
};
use super::measure::{print_row, ReadCounts, Strategy, TrialRow, BUDGET_BYTES, MIB};
use super::proxy::{FaultProxy, LogEntry};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_object_store::{UploadOutcome, UploadPolicy};
use std::fs;
use std::time::Duration;
use tempfile::NamedTempFile;

fn seed_for(label: &str) -> u64 {
    let hash = blake3::hash(label.as_bytes());
    let mut bytes = [0_u8; 8];
    bytes.copy_from_slice(&hash.as_bytes()[..8]);
    u64::from_le_bytes(bytes) | 1
}

#[derive(Default)]
struct Acc {
    elapsed: Duration,
    peak_delta: usize,
    peak_absolute: usize,
    reads: ReadCounts,
}

impl Acc {
    fn add(&mut self, attempt: &Attempt) {
        self.elapsed += attempt.elapsed;
        self.peak_delta = self.peak_delta.max(attempt.peak_delta);
        self.peak_absolute = self.peak_absolute.max(attempt.peak_absolute);
        self.reads.add(attempt.reads);
    }

    fn assert_budget(&self, label: &str) {
        assert!(
            self.peak_delta <= BUDGET_BYTES,
            "{label}: peak heap {} exceeds 32 MiB budget",
            self.peak_delta
        );
    }
}

fn put_body_bytes(log: &[LogEntry]) -> u64 {
    log.iter()
        .filter(|entry| entry.method == "PUT")
        .map(|entry| u64::try_from(entry.body_len).unwrap_or(u64::MAX))
        .sum()
}

fn assert_clean(harness: &Harness, label: &str) {
    let residual = harness.clean();
    assert!(residual.is_empty(), "{label}: residual {residual:?}");
    assert_eq!(
        active_uploads(&harness.cleanup),
        0,
        "{label}: active uploads"
    );
}

#[allow(clippy::too_many_arguments)]
fn trial_row(
    label: &str,
    len: usize,
    policy: UploadPolicy,
    strategy: Strategy,
    requests: u64,
    network_body_bytes: u64,
    retransmit_bytes: u64,
    acc: &Acc,
    readback: bool,
    outcome: &str,
) -> TrialRow {
    let row = TrialRow {
        case: label.to_owned(),
        file_len: u64::try_from(len).expect("length fits u64"),
        policy,
        strategy,
        requests,
        network_body_bytes,
        retransmit_bytes,
        reads: acc.reads,
        elapsed: acc.elapsed,
        peak_heap_delta: acc.peak_delta,
        peak_heap_absolute: acc.peak_absolute,
        readback_verified: readback,
        outcome: outcome.into(),
    };
    print_row(&row);
    row
}

pub fn interruption_and_resume(harness: &Harness, rows: &mut Vec<TrialRow>) {
    let label = "interrupt-after-part1";
    let len = 21 * MIB;
    let policy = policy_for(8, 8);
    let path = harness.temp_path(label);
    let digest = write_file(&path, len, seed_for(label));
    let item = resource(digest, len);
    let checkpoint = harness.temp_path("interrupt-checkpoint");
    let mut control = TrialControl::new(checkpoint.clone()).with_stop_after(1);
    let first = run_attempt(&harness.writer, &item, &path, policy, &mut control);
    assert_eq!(first.result, Err(StoreError::Unavailable));
    assert!(checkpoint.exists());
    let json = read_checkpoint(&checkpoint);
    assert_eq!(
        json["checkpoint"]["parts"].as_array().map(Vec::len),
        Some(1)
    );
    assert!(json["checkpoint"]["in_flight"].is_null());
    assert_eq!(active_uploads(&harness.cleanup), 1);
    assert!(object_absent(&harness.writer, &item));
    let mut acc = Acc::default();
    acc.add(&first);
    let mut control = TrialControl::new(checkpoint.clone());
    let second = run_attempt(&harness.writer, &item, &path, policy, &mut control);
    assert!(
        matches!(&second.result, Ok(UploadOutcome::Verified { .. })),
        "resumed upload failed: {:?}",
        second.result
    );
    acc.add(&second);
    acc.assert_budget(label);
    assert_eq!(second.reads.resume_prefix, 8 * MIB as u64);
    assert_eq!(second.reads.retry, 0);
    assert_eq!(second.reads.send, 13 * MIB as u64);
    let strategy = control.strategy(len as u64);
    assert_eq!(
        strategy,
        Strategy::Multipart {
            part_size: 8 * MIB,
            parts: 3,
        }
    );
    let verified = verify_remote(&harness.writer, &item).expect("readback after resume");
    assert_eq!(verified, len as u64);
    assert!(!checkpoint.exists());
    assert_clean(harness, label);
    fs::remove_file(&path).expect("remove source");
    let row = trial_row(
        label,
        len,
        policy,
        strategy,
        u64::try_from(3 + 5).expect("request count"),
        len as u64,
        0,
        &acc,
        true,
        "Unavailable then resumed; no retransmitted part",
    );
    rows.push(row);
}

#[allow(clippy::too_many_lines)]
pub fn proxy_lost_response_cases(harness: &Harness, rows: &mut Vec<TrialRow>) {
    let proxy = FaultProxy::start(&harness.env);
    let mut writer = proxy.client(&harness.env, &harness.prefix, false);
    let cleanup = proxy.client(&harness.env, &harness.prefix, true);
    let capabilities = writer
        .verify_transfer_contract(&cleanup)
        .expect("proxy transfer contract");
    assert!(!capabilities.writer_may_delete_claims);
    assert_clean(harness, "proxy-contract");
    proxy.reset_log();

    // Single PUT lost response: the client must verify the committed object
    // and must not resend the body.
    let label = "lost-response-single-put";
    let len = MIB;
    let policy = UploadPolicy::default();
    let path = harness.temp_path(label);
    let digest = write_file(&path, len, seed_for(label));
    let item = resource(digest, len);
    proxy.inject_drop_response_on_single_put();
    let checkpoint = harness.temp_path("lost-single-checkpoint");
    let mut control = TrialControl::new(checkpoint.clone());
    let attempt = run_attempt(&writer, &item, &path, policy, &mut control);
    assert!(
        matches!(&attempt.result, Ok(UploadOutcome::Verified { .. })),
        "single lost response not reconciled: {:?}",
        attempt.result
    );
    let mut acc = Acc::default();
    acc.add(&attempt);
    acc.assert_budget(label);
    assert_eq!(attempt.reads.send, len as u64);
    assert_eq!(attempt.reads.remote_verify, len as u64);
    assert_eq!(attempt.reads.retry, 0);
    let log = proxy.requests();
    assert_eq!(log.len(), 3, "existing GET, PUT, reconciliation GET");
    assert_eq!(log.iter().filter(|entry| entry.faulted).count(), 1);
    let put = log
        .iter()
        .find(|entry| entry.method == "PUT")
        .expect("single PUT logged");
    assert!(put.faulted);
    assert_eq!(put.status, Some(200));
    assert_eq!(put.part_number, None);
    assert_eq!(put_body_bytes(&log), len as u64);
    let verified = verify_remote(&harness.writer, &item).expect("single lost readback");
    assert_eq!(verified, len as u64);
    assert!(!checkpoint.exists());
    assert_clean(harness, label);
    fs::remove_file(&path).expect("remove single source");
    let row = trial_row(
        label,
        len,
        policy,
        Strategy::SinglePut,
        u64::try_from(log.len()).expect("requests fit u64"),
        len as u64,
        0,
        &acc,
        true,
        "dropped PUT response; verified existing object without resend",
    );
    rows.push(row);
    proxy.reset_log();

    // Multipart part response lost: the server already accepted part 2, so
    // resume re-sends only that unproven part after verifying the prefix.
    let label = "lost-response-part2";
    let len = 16 * MIB;
    let policy = policy_for(8, 8);
    let path = harness.temp_path(label);
    let digest = write_file(&path, len, seed_for(label));
    let item = resource(digest, len);
    proxy.inject_drop_response_on_part(2);
    let checkpoint = harness.temp_path("lost-part-checkpoint");
    let mut control = TrialControl::new(checkpoint.clone());
    let first = run_attempt(&writer, &item, &path, policy, &mut control);
    assert!(
        matches!(
            &first.result,
            Err(StoreError::Unknown | StoreError::Unavailable)
        ),
        "lost response must be transient: {:?}",
        first.result
    );
    assert!(checkpoint.exists());
    let json = read_checkpoint(&checkpoint);
    assert_eq!(
        json["checkpoint"]["parts"].as_array().map(Vec::len),
        Some(1)
    );
    assert!(json["checkpoint"]["in_flight"].is_string());
    assert_eq!(active_uploads(&harness.cleanup), 1);
    assert!(object_absent(&harness.writer, &item));
    let mut acc = Acc::default();
    acc.add(&first);
    let mut control = TrialControl::new(checkpoint.clone());
    let second = run_attempt(&writer, &item, &path, policy, &mut control);
    assert!(
        matches!(&second.result, Ok(UploadOutcome::Verified { .. })),
        "multipart lost response not resumed: {:?}",
        second.result
    );
    acc.add(&second);
    acc.assert_budget(label);
    assert_eq!(second.reads.retry, 8 * MIB as u64);
    assert_eq!(second.reads.resume_prefix, 8 * MIB as u64);
    assert_eq!(second.reads.send, 0);
    let strategy = control.strategy(len as u64);
    assert_eq!(
        strategy,
        Strategy::Multipart {
            part_size: 8 * MIB,
            parts: 2,
        }
    );
    let log = proxy.requests();
    assert_eq!(log.len(), 8, "N+6 protocol requests for 2 parts");
    assert_eq!(log.iter().filter(|entry| entry.faulted).count(), 1);
    let part2: Vec<_> = log
        .iter()
        .filter(|entry| entry.method == "PUT" && entry.part_number == Some(2))
        .collect();
    assert_eq!(part2.len(), 2, "part 2 sent once, then re-sent once");
    assert!(part2
        .iter()
        .any(|entry| entry.faulted && entry.status == Some(200)));
    assert_eq!(
        log.iter()
            .filter(|entry| entry.method == "PUT" && entry.part_number == Some(1))
            .count(),
        1
    );
    let body = put_body_bytes(&log);
    assert_eq!(body, 24 * MIB as u64);
    assert_eq!(body - len as u64, 8 * MIB as u64);
    let verified = verify_remote(&harness.writer, &item).expect("multipart lost readback");
    assert_eq!(verified, len as u64);
    assert!(!checkpoint.exists());
    assert_clean(harness, label);
    fs::remove_file(&path).expect("remove multipart source");
    let row = trial_row(
        label,
        len,
        policy,
        strategy,
        u64::try_from(log.len()).expect("requests fit u64"),
        body,
        body - len as u64,
        &acc,
        true,
        "dropped part 2 response; only unproven 8 MiB part re-sent",
    );
    rows.push(row);
    drop(proxy);
}

#[allow(clippy::too_many_lines)]
pub fn source_change_cases(harness: &Harness, rows: &mut Vec<TrialRow>) {
    // Single PUT: content no longer matches the expected digest before send.
    let label = "source-change-single-pre-send";
    let len = MIB;
    let policy = UploadPolicy::default();
    let path = harness.temp_path(label);
    let digest = write_file(&path, len, seed_for(label));
    let item = resource(digest, len);
    let _ = super::harness::replace_file(&path, len, seed_for("single-replacement"));
    let checkpoint = harness.temp_path("source-single-checkpoint");
    let mut control = TrialControl::new(checkpoint.clone());
    let attempt = run_attempt(&harness.writer, &item, &path, policy, &mut control);
    assert_eq!(attempt.result, Err(StoreError::Changed));
    let mut acc = Acc::default();
    acc.add(&attempt);
    acc.assert_budget(label);
    assert_eq!(attempt.reads.source_changed, len as u64);
    assert_eq!(attempt.reads.send, 0);
    assert!(object_absent(&harness.writer, &item));
    assert!(!checkpoint.exists());
    assert_clean(harness, label);
    fs::remove_file(&path).expect("remove single source");
    let row = trial_row(
        label,
        len,
        policy,
        Strategy::SinglePut,
        1,
        0,
        0,
        &acc,
        false,
        "Changed: replaced source rejected before PUT",
    );
    rows.push(row);

    // Multipart: replace the path after part 1 is confirmed. The open handle
    // still reads old bytes, but the path check must stop before part 2.
    let label = "source-change-mid-upload";
    let len = 21 * MIB;
    let policy = policy_for(8, 8);
    let path = harness.temp_path(label);
    let digest = write_file(&path, len, seed_for(label));
    let item = resource(digest, len);
    let replacement =
        NamedTempFile::new_in(path.parent().expect("source parent")).expect("create replacement");
    let _ = write_file(replacement.path(), len, seed_for("mid-replacement"));
    let mut replacement = Some(replacement);
    let replace_path = path.clone();
    let checkpoint = harness.temp_path("source-mid-checkpoint");
    let mut control = TrialControl::new(checkpoint.clone()).with_on_part(move |parts| {
        if parts == 1 {
            if let Some(file) = replacement.take() {
                file.persist(&replace_path)
                    .expect("replace source mid-upload");
            }
        }
    });
    let attempt = run_attempt(&harness.writer, &item, &path, policy, &mut control);
    assert_eq!(attempt.result, Err(StoreError::Changed));
    let mut acc = Acc::default();
    acc.add(&attempt);
    acc.assert_budget(label);
    assert_eq!(control.max_parts_saved, 1);
    assert_eq!(attempt.reads.source_changed, 16 * MIB as u64);
    assert!(object_absent(&harness.writer, &item));
    assert!(!checkpoint.exists());
    assert_clean(harness, label);
    fs::remove_file(&path).expect("remove mid source");
    let row = trial_row(
        label,
        len,
        policy,
        Strategy::Multipart {
            part_size: 8 * MIB,
            parts: 3,
        },
        4,
        8 * MIB as u64,
        0,
        &acc,
        false,
        "Changed: path replaced after part 1; old upload aborted, no object",
    );
    rows.push(row);

    // Resume with changed prefix: evidence mismatch must abort the old upload
    // without reading or sending new bytes.
    let label = "source-change-before-resume";
    let len = 21 * MIB;
    let policy = policy_for(8, 8);
    let path = harness.temp_path(label);
    let digest = write_file(&path, len, seed_for(label));
    let item = resource(digest, len);
    let checkpoint = harness.temp_path("source-resume-checkpoint");
    let mut control = TrialControl::new(checkpoint.clone()).with_stop_after(1);
    let first = run_attempt(&harness.writer, &item, &path, policy, &mut control);
    assert_eq!(first.result, Err(StoreError::Unavailable));
    assert_eq!(active_uploads(&harness.cleanup), 1);
    assert!(checkpoint.exists());
    let _ = super::harness::replace_file(&path, len, seed_for("resume-replacement"));
    let mut acc = Acc::default();
    acc.add(&first);
    let mut control = TrialControl::new(checkpoint.clone());
    let second = run_attempt(&harness.writer, &item, &path, policy, &mut control);
    assert_eq!(second.result, Err(StoreError::Changed));
    acc.add(&second);
    acc.assert_budget(label);
    assert_eq!(second.reads.source_changed, 0);
    assert_eq!(second.reads.send, 0);
    assert_eq!(second.reads.retry, 0);
    assert!(object_absent(&harness.writer, &item));
    assert!(!checkpoint.exists());
    assert_clean(harness, label);
    fs::remove_file(&path).expect("remove resume source");
    let row = trial_row(
        label,
        len,
        policy,
        Strategy::Multipart {
            part_size: 8 * MIB,
            parts: 3,
        },
        4,
        8 * MIB as u64,
        0,
        &acc,
        false,
        "Changed: source prefix evidence mismatch on resume; old upload aborted",
    );
    rows.push(row);
}

pub fn whole_track_resume(harness: &Harness, rows: &mut Vec<TrialRow>) {
    // An external network blip can interrupt one resume attempt after the
    // server kept the upload. The design leaves the checkpoint resumable, but
    // this acceptance scenario verifies one clean run; rerun only the whole
    // scenario on transient interruptions and still require the full checks.
    const MAX_SCENARIO_ATTEMPTS: usize = 3;
    for attempt_index in 0..MAX_SCENARIO_ATTEMPTS {
        match whole_track_once(harness, rows) {
            Ok(()) => return,
            Err(StoreError::Unknown | StoreError::Unavailable)
                if attempt_index + 1 < MAX_SCENARIO_ATTEMPTS =>
            {
                println!(
                    "whole-track scenario interrupted transiently; cleaning isolated prefix and rerunning"
                );
                let residual = harness.clean();
                assert!(
                    residual.is_empty(),
                    "transient retry left residual: {residual:?}"
                );
                assert_eq!(
                    active_uploads(&harness.cleanup),
                    0,
                    "transient retry left active uploads"
                );
            }
            Err(error) => panic!("whole track scenario failed: {error:?}"),
        }
    }
}

fn whole_track_once(harness: &Harness, rows: &mut Vec<TrialRow>) -> StoreResult<()> {
    let label = "whole-track-72MiB";
    let len = 72 * MIB;
    let policy = UploadPolicy::default();
    let path = harness.temp_path(label);
    let digest = write_file(&path, len, seed_for(label));
    let item = resource(digest, len);
    let checkpoint = harness.temp_path("whole-track-checkpoint");
    let mut control = TrialControl::new(checkpoint.clone()).with_stop_after(3);
    let first = run_attempt(&harness.writer, &item, &path, policy, &mut control);
    let reached_controlled_stop = matches!(&first.result, Err(StoreError::Unavailable))
        && checkpoint.exists()
        && read_checkpoint(&checkpoint)["checkpoint"]["parts"]
            .as_array()
            .is_some_and(|parts| parts.len() == 3);
    if !reached_controlled_stop {
        if let Err(error @ (StoreError::Unknown | StoreError::Unavailable)) = &first.result {
            fs::remove_file(&path).expect("remove interrupted whole track");
            return Err(*error);
        }
        panic!("whole track first attempt failed: {:?}", first.result);
    }
    assert!(checkpoint.exists());
    let json = read_checkpoint(&checkpoint);
    assert_eq!(
        json["checkpoint"]["parts"].as_array().map(Vec::len),
        Some(3)
    );
    assert_eq!(active_uploads(&harness.cleanup), 1);
    assert!(object_absent(&harness.writer, &item));
    let mut acc = Acc::default();
    acc.add(&first);
    let mut control = TrialControl::new(checkpoint.clone());
    let second = run_attempt(&harness.writer, &item, &path, policy, &mut control);
    if let Err(error @ (StoreError::Unknown | StoreError::Unavailable)) = second.result {
        assert!(
            checkpoint.exists(),
            "transient resume must keep the checkpoint"
        );
        assert_eq!(
            active_uploads(&harness.cleanup),
            1,
            "transient resume must keep one server upload"
        );
        assert!(
            object_absent(&harness.writer, &item),
            "transient resume must not publish"
        );
        fs::remove_file(&path).expect("remove interrupted whole track");
        return Err(error);
    }
    assert!(
        matches!(&second.result, Ok(UploadOutcome::Verified { .. })),
        "whole track resume failed: {:?}",
        second.result
    );
    acc.add(&second);
    acc.assert_budget(label);
    assert_eq!(second.reads.resume_prefix, 24 * MIB as u64);
    assert_eq!(second.reads.send, 48 * MIB as u64);
    assert_eq!(second.reads.retry, 0);
    let strategy = control.strategy(len as u64);
    assert_eq!(
        strategy,
        Strategy::Multipart {
            part_size: 8 * MIB,
            parts: 9,
        }
    );
    let verified = verify_remote(&harness.writer, &item).expect("whole track readback");
    assert_eq!(verified, len as u64);
    assert!(!checkpoint.exists());
    assert_clean(harness, label);
    fs::remove_file(&path).expect("remove whole track");
    let row = trial_row(
        label,
        len,
        policy,
        strategy,
        u64::try_from(9 + 5).expect("request count"),
        len as u64,
        0,
        &acc,
        true,
        "Unavailable after part 3; resumed parts 4-9; full BLAKE3 readback verified",
    );
    rows.push(row);
    Ok(())
}
