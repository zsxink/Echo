//! Upload checkpoint lifecycle: resume, lost replies, damage, ownership,
//! source changes, denial/cancellation and cleanup.
use super::common::{
    begins, checkpoint_json, client, completions, part_puts, temp_path, write_json, FileControl,
};
use super::harness::server::Action;
use super::harness::{MULTI, PART};
use echo_core::application::ports::object_store::StoreError;
use echo_core::domain::object_store::{Digest, Resource, ResourceKind};
use echo_object_store::UploadOutcome;
use std::fs;
use tempfile::NamedTempFile;
use uuid::Uuid;

fn original(bytes: &[u8]) -> (NamedTempFile, Resource) {
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), bytes).unwrap();
    let resource = Resource {
        digest: Digest::of(bytes),
        byte_len: bytes.len() as u64,
        resource_space_id: Uuid::new_v4(),
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![Uuid::new_v4()],
    };
    (file, resource)
}

fn stop_after_first_part(
    server: &super::harness::server::Server,
    client: &echo_object_store::S3Client,
    file: &NamedTempFile,
    item: &Resource,
    checkpoint: &std::path::Path,
) {
    let mut control = FileControl::new(checkpoint.to_path_buf());
    control.stop_after_part = Some(StoreError::Unavailable);
    assert_eq!(
        client.upload_file(item, file.path(), MULTI, &mut control),
        Err(StoreError::Unavailable)
    );
    assert_eq!(server.active_uploads(), 1);
    assert!(checkpoint.exists());
    assert!(!temp_path(checkpoint).exists());
}

#[test]
fn resumes_after_part_boundary_and_cleans_private_checkpoint() {
    let (server, client) = client();
    let bytes = vec![7; PART + 123];
    let (file, item) = original(&bytes);
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = dir.path().join("upload.json");
    stop_after_first_part(&server, &client, &file, &item, &checkpoint);

    let json = checkpoint_json(&checkpoint);
    assert_eq!(json["format_version"], 1);
    assert_eq!(json["checkpoint"]["format_version"], 1);
    assert_eq!(json["checkpoint"]["parts"].as_array().unwrap().len(), 1);
    assert!(json["checkpoint"]["in_flight"].is_null());
    let mut keys: Vec<_> = json["checkpoint"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "binding",
            "byte_len",
            "digest",
            "format_version",
            "in_flight",
            "part_size",
            "parts",
            "resource_space_id",
            "source",
            "upload_id",
        ]
    );

    server.reset_log();
    let mut control = FileControl::new(checkpoint.clone());
    let outcome = client
        .upload_file(&item, file.path(), MULTI, &mut control)
        .unwrap();
    assert!(matches!(outcome, UploadOutcome::Verified { .. }));
    assert_eq!(server.get(&item.key()).unwrap(), bytes);
    assert_eq!(server.active_uploads(), 0);
    assert!(!checkpoint.exists());
    assert!(!temp_path(&checkpoint).exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    let log = server.requests();
    assert_eq!(begins(&log), 0);
    assert_eq!(part_puts(&log), [2]);
    assert_eq!(completions(&log), 1);
}

#[test]
fn lost_part_reply_and_stale_temp_redo_only_the_unproven_part() {
    let (server, client) = client();
    let bytes = vec![11; PART + 200];
    let (file, item) = original(&bytes);
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = dir.path().join("upload.json");
    server.intercept(|request| {
        if request.method == "PUT"
            && request.query.get("partNumber").map(String::as_str) == Some("2")
        {
            Action::LoseResponse
        } else {
            Action::Pass
        }
    });
    let mut control = FileControl::new(checkpoint.clone());
    assert!(matches!(
        client.upload_file(&item, file.path(), MULTI, &mut control),
        Err(StoreError::Unknown | StoreError::Unavailable)
    ));
    assert_eq!(server.active_uploads(), 1);
    let json = checkpoint_json(&checkpoint);
    assert_eq!(json["checkpoint"]["parts"].as_array().unwrap().len(), 1);
    assert!(json["checkpoint"]["in_flight"].is_string());
    fs::write(temp_path(&checkpoint), b"{\"format_version\":1,").unwrap();

    server.intercept(|_| Action::Pass);
    server.reset_log();
    let mut control = FileControl::new(checkpoint.clone());
    let outcome = client
        .upload_file(&item, file.path(), MULTI, &mut control)
        .unwrap();
    assert!(matches!(outcome, UploadOutcome::Verified { .. }));
    assert_eq!(server.get(&item.key()).unwrap(), bytes);
    assert_eq!(server.active_uploads(), 0);
    assert!(!checkpoint.exists());
    assert!(!temp_path(&checkpoint).exists());
    let log = server.requests();
    assert_eq!(begins(&log), 0);
    assert_eq!(part_puts(&log), [2]);
    assert_eq!(completions(&log), 1);
}

#[test]
fn damaged_private_checkpoint_redoes_without_confirming_business() {
    for damage in ["truncated", "bad_json", "bad_checksum", "wrong_version"] {
        let (server, client) = client();
        let bytes = vec![13; PART + 321];
        let (file, item) = original(&bytes);
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = dir.path().join("upload.json");
        stop_after_first_part(&server, &client, &file, &item, &checkpoint);
        let old_id = checkpoint_json(&checkpoint)["checkpoint"]["upload_id"]
            .as_str()
            .unwrap()
            .to_owned();
        match damage {
            "truncated" => {
                let raw = fs::read(&checkpoint).unwrap();
                fs::write(&checkpoint, &raw[..raw.len() / 2]).unwrap();
            }
            "bad_json" => fs::write(&checkpoint, b"{not-json").unwrap(),
            "bad_checksum" => {
                let mut json = checkpoint_json(&checkpoint);
                json["checksum"] = Digest::of(b"tampered").to_string().into();
                write_json(&checkpoint, &json);
            }
            _ => {
                let mut json = checkpoint_json(&checkpoint);
                json["format_version"] = 2.into();
                write_json(&checkpoint, &json);
            }
        }
        server.reset_log();
        let mut control = FileControl::new(checkpoint.clone());
        let result = client.upload_file(&item, file.path(), MULTI, &mut control);
        assert!(
            matches!(result, Ok(UploadOutcome::Verified { .. })),
            "{damage}"
        );
        assert_eq!(server.get(&item.key()).unwrap(), bytes);
        assert_eq!(server.active_uploads(), 1);
        assert!(!checkpoint.exists());
        assert!(!temp_path(&checkpoint).exists());
        let log = server.requests();
        assert_eq!(begins(&log), 1, "{damage}");
        assert_eq!(completions(&log), 1, "{damage}");
        assert_eq!(part_puts(&log), [1, 2], "{damage}");
        assert!(log
            .iter()
            .all(|request| request.query.get("uploadId").map(String::as_str)
                != Some(old_id.as_str())));
    }
}

#[test]
fn foreign_identity_and_resource_version_are_rejected_and_preserved() {
    let (server, client) = client();
    let bytes = vec![17; PART + 77];
    let (file, item) = original(&bytes);
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = dir.path().join("upload.json");
    stop_after_first_part(&server, &client, &file, &item, &checkpoint);
    let saved = fs::read(&checkpoint).unwrap();

    let other_space = Resource {
        resource_space_id: Uuid::new_v4(),
        ..item.clone()
    };
    let other_length = Resource {
        byte_len: item.byte_len + 1,
        ..item.clone()
    };
    for wrong in [&other_space, &other_length] {
        server.reset_log();
        let mut control = FileControl::new(checkpoint.clone());
        assert_eq!(
            client.upload_file(wrong, file.path(), MULTI, &mut control),
            Err(StoreError::Invalid)
        );
        assert!(server.requests().is_empty());
        assert_eq!(fs::read(&checkpoint).unwrap(), saved);
        let mut control = FileControl::new(checkpoint.clone());
        assert_eq!(
            client.abort_file_upload(wrong, &mut control),
            Err(StoreError::Invalid)
        );
        assert!(server.requests().is_empty());
        assert_eq!(fs::read(&checkpoint).unwrap(), saved);
    }
    assert_eq!(server.active_uploads(), 1);

    let mut control = FileControl::new(checkpoint.clone());
    client.abort_file_upload(&item, &mut control).unwrap();
    assert_eq!(server.active_uploads(), 0);
    assert!(!checkpoint.exists());
    assert!(!temp_path(&checkpoint).exists());
}

#[test]
fn source_change_discards_old_checkpoint_and_remote_upload() {
    let (server, client) = client();
    let bytes = vec![19; PART + 55];
    let (file, item) = original(&bytes);
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = dir.path().join("upload.json");
    stop_after_first_part(&server, &client, &file, &item, &checkpoint);

    let replacement = NamedTempFile::new_in(file.path().parent().unwrap()).unwrap();
    fs::write(replacement.path(), vec![23; bytes.len()]).unwrap();
    replacement.persist(file.path()).unwrap();
    server.reset_log();
    let mut control = FileControl::new(checkpoint.clone());
    assert_eq!(
        client.upload_file(&item, file.path(), MULTI, &mut control),
        Err(StoreError::Changed)
    );
    assert_eq!(server.active_uploads(), 0);
    assert!(server.get(&item.key()).is_none());
    assert!(!checkpoint.exists());
    assert!(!temp_path(&checkpoint).exists());
    let log = server.requests();
    assert!(part_puts(&log).is_empty());
    assert_eq!(completions(&log), 0);
    assert_eq!(
        log.iter()
            .filter(|request| request.method == "DELETE")
            .count(),
        1
    );
}

#[test]
fn denied_preserves_checkpoint_and_cancelled_cleans_it() {
    let (server, client) = client();
    let bytes = vec![29; PART + 33];
    let (file, item) = original(&bytes);
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = dir.path().join("upload.json");
    stop_after_first_part(&server, &client, &file, &item, &checkpoint);

    server.intercept(|request| {
        if request.method == "POST" && request.query.contains_key("uploadId") {
            Action::Status(403)
        } else {
            Action::Pass
        }
    });
    let mut control = FileControl::new(checkpoint.clone());
    assert_eq!(
        client.upload_file(&item, file.path(), MULTI, &mut control),
        Err(StoreError::Denied)
    );
    assert!(checkpoint.exists());
    assert_eq!(server.active_uploads(), 1);

    server.intercept(|_| Action::Pass);
    let mut control = FileControl::new(checkpoint.clone());
    client
        .upload_file(&item, file.path(), MULTI, &mut control)
        .unwrap();
    assert_eq!(server.get(&item.key()).unwrap(), bytes);
    assert_eq!(server.active_uploads(), 0);
    assert!(!checkpoint.exists());

    let (server2, client2) = super::common::client();
    let (file2, item2) = original(&bytes);
    let dir2 = tempfile::tempdir().unwrap();
    let checkpoint2 = dir2.path().join("upload.json");
    stop_after_first_part(&server2, &client2, &file2, &item2, &checkpoint2);
    let mut control = FileControl::new(checkpoint2.clone());
    control.stop = Some(StoreError::Cancelled);
    assert_eq!(
        client2.upload_file(&item2, file2.path(), MULTI, &mut control),
        Err(StoreError::Cancelled)
    );
    assert_eq!(server2.active_uploads(), 0);
    assert!(!checkpoint2.exists());
    assert!(!temp_path(&checkpoint2).exists());
}

#[cfg(unix)]
#[test]
fn symlinked_checkpoint_is_not_followed_or_overwritten() {
    let (server, client) = client();
    let bytes = vec![31; PART + 11];
    let (file, item) = original(&bytes);
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside.json");
    fs::write(&outside, b"foreign").unwrap();
    let checkpoint = dir.path().join("upload.json");
    std::os::unix::fs::symlink(&outside, &checkpoint).unwrap();
    let mut control = FileControl::new(checkpoint.clone());
    assert_eq!(
        client.upload_file(&item, file.path(), MULTI, &mut control),
        Err(StoreError::Invalid)
    );
    assert!(server.requests().is_empty());
    assert_eq!(fs::read(&outside).unwrap(), b"foreign");
    assert!(fs::symlink_metadata(&checkpoint)
        .unwrap()
        .file_type()
        .is_symlink());
}
