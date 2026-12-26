//! Fresh-upload strategy matrix: 8/32/64 MiB thresholds, budget-capped
//! single PUT boundary, part sizes and the 32 MiB transfer-buffer budget.
use super::harness::{
    active_uploads, object_absent, policy_for, resource, run_attempt, verify_remote, write_file,
    Harness, TrialControl,
};
use super::measure::{print_row, Strategy, TrialRow, BUDGET_BYTES, MIB};
use echo_core::application::ports::object_store::StoreError;
use echo_object_store::{UploadOutcome, UploadPolicy};
use std::fs;

const TRANSFER_BUFFER_LIMIT: usize = 16 * MIB;

fn seed_for(label: &str) -> u64 {
    let hash = blake3::hash(label.as_bytes());
    let mut bytes = [0_u8; 8];
    bytes.copy_from_slice(&hash.as_bytes()[..8]);
    u64::from_le_bytes(bytes) | 1
}

fn expected_parts(policy: UploadPolicy, len: usize) -> usize {
    usize::try_from(
        u64::try_from(len)
            .expect("length fits u64")
            .div_ceil(u64::try_from(policy.part_size).expect("part size fits u64")),
    )
    .expect("part count fits usize")
}

fn expected_multipart(policy: UploadPolicy, len: usize) -> bool {
    u64::try_from(len).expect("length fits u64")
        > policy
            .single_put_limit
            .min(u64::try_from(TRANSFER_BUFFER_LIMIT).expect("buffer limit fits u64"))
}

pub fn run_fresh(
    harness: &Harness,
    rows: &mut Vec<TrialRow>,
    label: &str,
    len: usize,
    policy: UploadPolicy,
    verify_readback: bool,
) -> TrialRow {
    let path = harness.temp_path(label);
    let digest = write_file(&path, len, seed_for(label));
    let item = resource(digest, len);
    let checkpoint = harness.temp_path(&format!("{label}-checkpoint"));
    let mut control = TrialControl::new(checkpoint.clone());
    let attempt = run_attempt(&harness.writer, &item, &path, policy, &mut control);
    let outcome = attempt
        .result
        .unwrap_or_else(|error| panic!("{label}: unexpected upload error {error:?}"));
    assert!(
        matches!(outcome, UploadOutcome::Verified { .. }),
        "{label}: expected verified outcome"
    );
    let strategy = control.strategy(u64::try_from(len).expect("length fits u64"));
    let multipart = expected_multipart(policy, len);
    let expected = if multipart {
        Strategy::Multipart {
            part_size: policy.part_size,
            parts: expected_parts(policy, len),
        }
    } else {
        Strategy::SinglePut
    };
    assert_eq!(strategy, expected, "{label}: strategy mismatch");
    assert!(
        attempt.peak_delta <= BUDGET_BYTES,
        "{label}: peak heap {} exceeds 32 MiB budget",
        attempt.peak_delta
    );
    let requests = match strategy {
        Strategy::SinglePut => 2,
        Strategy::Multipart { parts, .. } => u64::try_from(parts).expect("parts fit u64") + 3,
    };
    let expected_reads = u64::try_from(len).expect("length fits u64");
    assert_eq!(
        attempt.reads.send, expected_reads,
        "{label}: fresh upload must read source once"
    );
    assert_eq!(attempt.reads.retry, 0, "{label}: unexpected retry reads");
    assert_eq!(
        attempt.reads.resume_prefix, 0,
        "{label}: unexpected resume reads"
    );
    assert_eq!(
        attempt.reads.source_changed, 0,
        "{label}: unexpected source change"
    );
    let readback_verified = if verify_readback {
        let verified = verify_remote(&harness.writer, &item)
            .unwrap_or_else(|error| panic!("{label}: readback failed {error:?}"));
        assert_eq!(
            verified, expected_reads,
            "{label}: readback length mismatch"
        );
        true
    } else {
        false
    };
    let residual = harness.clean();
    assert!(
        residual.is_empty(),
        "{label}: residual after fresh upload: {residual:?}"
    );
    assert_eq!(
        active_uploads(&harness.cleanup),
        0,
        "{label}: upload left active"
    );
    assert!(!checkpoint.exists(), "{label}: checkpoint was not cleared");
    fs::remove_file(&path).expect("remove source file");
    let row = TrialRow {
        case: label.to_owned(),
        file_len: expected_reads,
        policy,
        strategy,
        requests,
        network_body_bytes: expected_reads,
        retransmit_bytes: 0,
        reads: attempt.reads,
        elapsed: attempt.elapsed,
        peak_heap_delta: attempt.peak_delta,
        peak_heap_absolute: attempt.peak_absolute,
        readback_verified,
        outcome: "ok".into(),
    };
    print_row(&row);
    rows.push(row.clone());
    row
}

pub fn threshold_matrix(harness: &Harness, rows: &mut Vec<TrialRow>) {
    for (label, threshold_mib) in [
        ("threshold-8", 8),
        ("threshold-32", 32),
        ("threshold-64", 64),
    ] {
        let policy = policy_for(threshold_mib, 8);
        let base = threshold_mib * MIB;
        for (suffix, len) in [("below", base - 1), ("equal", base), ("above", base + 1)] {
            let label = format!("{label}-{suffix}");
            let verify = threshold_mib == 8 || suffix == "above";
            let row = run_fresh(harness, rows, &label, len, policy, verify);
            let expected = if threshold_mib == 8 && suffix != "above" {
                Strategy::SinglePut
            } else {
                Strategy::Multipart {
                    part_size: 8 * MIB,
                    parts: expected_parts(policy, len),
                }
            };
            assert_eq!(
                row.strategy, expected,
                "{label}: threshold boundary strategy"
            );
        }
    }
}

pub fn buffer_boundary(harness: &Harness, rows: &mut Vec<TrialRow>) {
    let policy = policy_for(32, 8);
    let below = TRANSFER_BUFFER_LIMIT;
    let above = TRANSFER_BUFFER_LIMIT + 1;
    let row = run_fresh(harness, rows, "buffer-16MiB-single", below, policy, true);
    assert_eq!(row.strategy, Strategy::SinglePut);
    let row = run_fresh(
        harness,
        rows,
        "buffer-16MiB+1-multipart",
        above,
        policy,
        true,
    );
    assert_eq!(
        row.strategy,
        Strategy::Multipart {
            part_size: 8 * MIB,
            parts: 3,
        }
    );
    // The 32/64 MiB single PUT thresholds are capped at 16 MiB by the
    // production MAX_BUFFER (half of the 32 MiB combined budget); the
    // threshold matrix above confirms those candidates use multipart.
}

pub fn part_size_matrix(harness: &Harness, rows: &mut Vec<TrialRow>) {
    let len = 21 * MIB;
    for part_mib in [5, 8, 16] {
        let policy = policy_for(8, part_mib);
        let label = format!("part-{part_mib}MiB");
        let row = run_fresh(harness, rows, &label, len, policy, true);
        let parts = expected_parts(policy, len);
        assert_eq!(
            row.strategy,
            Strategy::Multipart {
                part_size: part_mib * MIB,
                parts,
            }
        );
        assert_eq!(
            row.requests,
            u64::try_from(parts).expect("parts fit u64") + 3,
            "{label}: request count"
        );
    }
}

pub fn invalid_policies_are_rejected(harness: &Harness) {
    let path = harness.temp_path("invalid-policy");
    let len = 1024;
    let digest = write_file(&path, len, seed_for("invalid-policy"));
    let item = resource(digest, len);
    for (label, part_size) in [("part-4MiB", 4 * MIB), ("part-32MiB", 32 * MIB)] {
        let policy = UploadPolicy {
            single_put_limit: u64::try_from(8 * MIB).expect("limit fits u64"),
            part_size,
        };
        let checkpoint = harness.temp_path(&format!("invalid-{label}-checkpoint"));
        let mut control = TrialControl::new(checkpoint.clone());
        let attempt = run_attempt(&harness.writer, &item, &path, policy, &mut control);
        assert_eq!(
            attempt.result,
            Err(StoreError::Invalid),
            "{label}: invalid part size must be rejected"
        );
        assert_eq!(
            control.saves, 0,
            "{label}: invalid policy saved a checkpoint"
        );
        assert!(
            object_absent(&harness.writer, &item),
            "{label}: object was published"
        );
        assert_eq!(
            active_uploads(&harness.cleanup),
            0,
            "{label}: upload started"
        );
        assert!(!checkpoint.exists(), "{label}: checkpoint file created");
        println!("invalid-policy | {label} | file=1024B | outcome=Invalid | network_requests=0");
    }
    fs::remove_file(&path).expect("remove invalid policy source");
}

pub fn default_matches_budget_policy() {
    let default = UploadPolicy::default();
    let selected = policy_for(8, 8);
    assert_eq!(default.single_put_limit, selected.single_put_limit);
    assert_eq!(default.part_size, selected.part_size);
    assert!(default.part_size >= 5 * MIB && default.part_size <= TRANSFER_BUFFER_LIMIT);
    assert!(
        u64::try_from(default.part_size).expect("part size fits u64")
            <= u64::try_from(BUDGET_BYTES).expect("budget fits u64")
    );
}
