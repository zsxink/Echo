//! Business receipts stay one per operation/claim regardless of checkpoint or
//! segment count; waiting backoff remains an in-memory hint.
use super::common::{checkpoint_json, client, temp_path, FileControl};
use super::harness::server::{Action, Request};
use super::harness::{
    assert_complete, blob_key_of, claim_for, claim_key_of, policy, put_claims, resource,
    write_file, Fixture, TestClock, MULTI, PART,
};
use echo_core::application::object_store::claims::{ClaimOutcome, TransferState};
use echo_core::application::ports::object_store::claims::{
    ClaimGuard, OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::StoreResult;
use echo_core::application::ports::ControlPlanePort;
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::{LibraryId, LibraryManifest};
use echo_core::domain::object_store::Resource;
use echo_core::infrastructure::filesystem::{RootControlPlane, RootRegistry, StagingManager};
use echo_core::LibraryRootId;
use echo_object_store::{FileTransfer, UploadCheckpoint, UploadCheckpointFile, UploadControl};
use std::fs;
use std::path::Path;
use std::time::Duration;
use uuid::Uuid;

fn upload_under_claims(
    fixture: &Fixture,
    bytes: &[u8],
    checkpoint: &Path,
) -> (Resource, Vec<Request>) {
    let file = write_file(bytes);
    let item = resource(fixture.space, bytes);
    let mut control = UploadCheckpointFile::new(checkpoint.to_path_buf());
    let clock = TestClock::new(0);
    let writer_id = Uuid::new_v4();
    let claims = fixture.claims(&clock, writer_id);
    let mut state = TransferState::default();
    let mut transfer =
        |item: &Resource, guard: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
            FileTransfer::new(&fixture.writer, file.path(), &mut control)
                .with_policy(MULTI)
                .transfer(item, guard)
        };
    let outcome = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(outcome, ClaimOutcome::Uploaded { .. }));
    assert_complete(fixture, &item, writer_id);
    let log = fixture.server.requests();
    (item, log)
}

fn count_files(path: &Path) -> usize {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .map(|entry| {
            let path = entry.unwrap().path();
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                count_files(&path)
            } else {
                1
            }
        })
        .sum()
}

fn count_dirs(path: &Path) -> usize {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .filter(|entry| {
            fs::symlink_metadata(entry.as_ref().unwrap().path())
                .unwrap()
                .is_dir()
        })
        .count()
}

fn permanent_snapshot(root: &Path) -> Vec<(String, u64)> {
    let mut files = Vec::new();
    walk(root, root, &mut files);
    files.sort();
    files
}

fn walk(root: &Path, dir: &Path, files: &mut Vec<(String, u64)>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let relative = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if relative == "echo/tmp" || relative.starts_with("echo/tmp/") {
            continue;
        }
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            walk(root, &path, files);
        } else {
            files.push((relative, meta.len()));
        }
    }
}

fn sample_checkpoint(path: &Path) -> UploadCheckpoint {
    let (server, client) = client();
    let bytes = vec![41; PART + 19];
    let file = write_file(&bytes);
    let item = resource(Uuid::new_v4(), &bytes);
    let mut control = FileControl::new(path.to_path_buf());
    control.stop_after_part =
        Some(echo_core::application::ports::object_store::StoreError::Unavailable);
    assert_eq!(
        client.upload_file(&item, file.path(), MULTI, &mut control),
        Err(echo_core::application::ports::object_store::StoreError::Unavailable)
    );
    assert_eq!(server.active_uploads(), 1);
    let mut checkpoint = UploadCheckpointFile::new(path.to_path_buf());
    checkpoint.load().unwrap().unwrap()
}

fn receipt_counts(replacements: usize, saved: &UploadCheckpoint) -> (usize, usize, Option<u64>) {
    let dir = tempfile::tempdir().unwrap();
    let root = LibraryRootId::new();
    let path = dir.path().join("library");
    fs::create_dir(&path).unwrap();
    let registry = RootRegistry::new();
    registry.register(root, &path);
    let control = RootControlPlane::new(registry.clone());
    let local = LibraryId::from_uuid(Uuid::new_v4());
    control
        .write_manifest(root, &LibraryManifest::new(local, "checkpoint-test"))
        .unwrap();
    let durable = control.durability().unwrap();
    let baseline = LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::Recovery, vec![]);
    durable.commit(root, &baseline).unwrap();
    let staging = StagingManager::new(registry).ensure_dir(root).unwrap();
    let private = staging.join("private");
    fs::create_dir_all(&private).unwrap();
    let mut file = UploadCheckpointFile::new(private.join("upload.json"));
    let before = permanent_snapshot(&path);
    for _ in 0..replacements {
        file.replace(Some(saved)).unwrap();
    }
    assert_eq!(permanent_snapshot(&path), before);
    let business = LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::Recovery, vec![]);
    durable.commit(root, &business).unwrap();
    let transactions = count_dirs(&path.join("echo/transactions"));
    let operations = count_files(&path.join("echo/state/operations"));
    let head = durable.persisted_head_sequence(root).unwrap();
    (transactions, operations, head)
}

#[test]
fn permanent_claim_record_does_not_grow_with_part_count() {
    let fixture = Fixture::shared();
    let dir = tempfile::tempdir().unwrap();
    let two_bytes = vec![0x2a; PART + 17];
    let two_checkpoint = dir.path().join("two.json");
    fixture.server.reset_log();
    let (two_item, two_log) = upload_under_claims(&fixture, &two_bytes, &two_checkpoint);
    assert_eq!(fixture.server.active_uploads(), 0);
    assert_eq!(
        fixture.server.get(&blob_key_of(&two_item)).unwrap(),
        two_bytes
    );
    assert_eq!(put_claims(&two_log).len(), 2);
    assert_eq!(super::common::part_puts(&two_log).len(), 2);
    assert_eq!(super::common::completions(&two_log), 1);
    assert!(!two_checkpoint.exists());
    assert!(!temp_path(&two_checkpoint).exists());

    let three_bytes = vec![0x3b; 2 * PART + 17];
    let three_checkpoint = dir.path().join("three.json");
    fixture.server.reset_log();
    let (three_item, three_log) = upload_under_claims(&fixture, &three_bytes, &three_checkpoint);
    assert_eq!(fixture.server.active_uploads(), 0);
    assert_eq!(
        fixture.server.get(&blob_key_of(&three_item)).unwrap(),
        three_bytes
    );
    assert_eq!(put_claims(&three_log).len(), 2);
    assert_eq!(super::common::part_puts(&three_log).len(), 3);
    assert_eq!(super::common::completions(&three_log), 1);
    assert!(!three_checkpoint.exists());
    assert!(!temp_path(&three_checkpoint).exists());

    let mut claim_keys: Vec<_> = fixture
        .server
        .keys()
        .into_iter()
        .filter(|key| key.starts_with("claims/"))
        .collect();
    claim_keys.sort_unstable();
    assert_eq!(
        claim_keys,
        [claim_key_of(&two_item), claim_key_of(&three_item)]
    );
}

#[test]
fn checkpoint_replacements_do_not_add_permanent_business_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let sample_path = dir.path().join("sample.json");
    let saved = sample_checkpoint(&sample_path);
    let json = checkpoint_json(&sample_path);
    assert_eq!(json["checkpoint"]["parts"].as_array().unwrap().len(), 1);
    let two = receipt_counts(2, &saved);
    let hundred = receipt_counts(100, &saved);
    assert_eq!(two, hundred);
    assert_eq!(two.0, 2);
    assert_eq!(two.2, Some(2));
}

#[test]
fn waiting_backoff_is_memory_only_and_creates_no_checkpoint() {
    let fixture = Fixture::shared();
    let bytes = b"waiting-backoff";
    let item = resource(fixture.space, bytes);
    let held = claim_for(&fixture, &item, Uuid::new_v4(), Uuid::new_v4(), 5);
    fixture.seed_claim(&held);
    fixture.server.reset_log();
    let mut attempts = 0;
    fixture.server.intercept(move |request| {
        if request.method == "PUT" && request.key.starts_with("claims/") {
            attempts += 1;
            if attempts == 1 {
                return Action::Status(412);
            }
        }
        Action::Pass
    });
    let clock = TestClock::new(0);
    let device = Uuid::new_v4();
    let claim_policy = policy(5, 1, 2, 3);
    let claims = fixture.claims_with_policy(&clock, device, claim_policy);
    let mut state = TransferState::default();
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = dir.path().join("upload.json");
    let mut transfer = |_: &Resource, _: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
        panic!("waiting must not transfer")
    };
    let first = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(
        first,
        ClaimOutcome::Waiting {
            retry_after: Some(_)
        }
    ));
    clock.advance_secs(8);
    let failed = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert_eq!(
        failed,
        ClaimOutcome::Waiting {
            retry_after: Some(Duration::from_secs(3))
        }
    );
    assert!(!checkpoint.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    assert!(fixture.server.get(&blob_key_of(&item)).is_none());
    assert_eq!(put_claims(&fixture.server.requests()).len(), 1);
}
