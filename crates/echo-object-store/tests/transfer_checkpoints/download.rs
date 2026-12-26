//! Download checkpoint lifecycle: persisted prefix, damaged receipt/prefix,
//! ownership, resource-space rotation, stale temporary files and cleanup.
use echo_core::application::ports::object_store::download::{
    DownloadFiles, DownloadIntent, Prefix,
};
use echo_core::domain::library::durability::DurableResource;
use echo_core::domain::library::LibraryId;
use echo_core::domain::object_store::journal::Scope;
use echo_core::domain::object_store::Digest;
use echo_core::infrastructure::filesystem::{RootControlPlane, RootRegistry};
use echo_core::LibraryRootId;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const AUDIO: &[u8] = include_bytes!("../../../../fixtures/audio/tone-short.wav");
const PREFIX: usize = 2711;

struct Root {
    _dir: tempfile::TempDir,
    id: LibraryRootId,
    path: PathBuf,
    files: RootControlPlane,
}

impl Root {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = LibraryRootId::new();
        let path = dir.path().join("library");
        fs::create_dir(&path).unwrap();
        let registry = RootRegistry::new();
        registry.register(root, &path);
        let files = RootControlPlane::new(registry);
        Self {
            _dir: dir,
            id: root,
            path,
            files,
        }
    }

    fn reopen(&self) -> RootControlPlane {
        let registry = RootRegistry::new();
        registry.register(self.id, &self.path);
        RootControlPlane::new(registry)
    }

    fn intent(&self, bytes: &[u8]) -> DownloadIntent {
        DownloadIntent {
            root: self.id,
            scope: Scope {
                local: LibraryId::from_uuid(Uuid::new_v4()),
                shared: Uuid::new_v4(),
                generation: 1,
                writer: Uuid::new_v4(),
            },
            operation: Uuid::new_v4(),
            batch_digest: Digest::of(b"checkpoint-batch").to_string(),
            expected: vec![],
            mime: "audio/wav".into(),
            resource_space: Uuid::new_v4(),
            destination: DurableResource {
                relative_path: "media/new.wav".into(),
                content_hash: Digest::of(bytes).to_string(),
                byte_length: bytes.len() as u64,
            },
            previous: None,
        }
    }

    fn slot(&self, intent: &DownloadIntent) -> PathBuf {
        self.path
            .join("echo/tmp")
            .join(intent.operation.to_string())
    }
}

fn prefix(bytes: &[u8], offset: usize, token: &str) -> Prefix {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&bytes[..offset]);
    Prefix {
        offset: offset as u64,
        token: token.into(),
        hasher,
    }
}

fn persist_prefix(files: &RootControlPlane, intent: &DownloadIntent, bytes: &[u8], offset: usize) {
    let mut slot = files.stage(intent).unwrap();
    slot.write_all(&bytes[..offset]).unwrap();
    slot.persist(&prefix(bytes, offset, "v1")).unwrap();
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct TestStamp {
    id: (u64, u64),
    len: u64,
    modified: (i64, i64),
}

#[derive(Serialize)]
struct ReceiptShape<'a> {
    format_version: u32,
    intent: &'a DownloadIntent,
    root: (u64, u64),
    target_dir: (u64, u64),
    previous: Option<()>,
    part: TestStamp,
    token: String,
    digest: String,
}

fn rewrite_receipt_version(receipt: &Path, intent: &DownloadIntent, version: u32) {
    let (stored, body): (String, serde_json::Value) =
        serde_json::from_slice(&fs::read(receipt).unwrap()).unwrap();
    let part: TestStamp = serde_json::from_value(body["part"].clone()).unwrap();
    let root: (u64, u64) = serde_json::from_value(body["root"].clone()).unwrap();
    let target_dir: (u64, u64) = serde_json::from_value(body["target_dir"].clone()).unwrap();
    let shape = |format_version| ReceiptShape {
        format_version,
        intent,
        root,
        target_dir,
        previous: None,
        part,
        token: body["token"].as_str().unwrap().to_owned(),
        digest: body["digest"].as_str().unwrap().to_owned(),
    };
    let original = serde_json::to_vec(&shape(1)).unwrap();
    assert_eq!(blake3::hash(&original).to_hex().to_string(), stored);
    let body = shape(version);
    let bytes = serde_json::to_vec(&body).unwrap();
    let checksum = blake3::hash(&bytes).to_hex().to_string();
    fs::write(receipt, serde_json::to_vec(&(checksum, body)).unwrap()).unwrap();
}

#[test]
fn persisted_prefix_survives_restart_and_completion_cleans_temp_residue() {
    let root = Root::new();
    let intent = root.intent(AUDIO);
    let slot = root.slot(&intent);
    let receipt = slot.join("download.json");
    let data = slot.join("download.part");
    persist_prefix(&root.files, &intent, AUDIO, PREFIX);
    assert_eq!(fs::read(&data).unwrap(), &AUDIO[..PREFIX]);
    let mut tail = fs::OpenOptions::new().append(true).open(&data).unwrap();
    tail.write_all(b"unticketed tail").unwrap();
    drop(tail);
    let mut expected = AUDIO[..PREFIX].to_vec();
    expected.extend_from_slice(b"unticketed tail");
    assert_eq!(fs::read(&data).unwrap(), expected);
    let (_, body): (String, serde_json::Value) =
        serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    assert_eq!(body["format_version"], 1);
    assert_eq!(body["part"]["len"], PREFIX as u64);
    assert_eq!(body["token"], "v1");
    assert_eq!(
        body["digest"],
        blake3::hash(&AUDIO[..PREFIX]).to_hex().to_string()
    );
    assert!(body["intent"]["resource_space"].is_string());
    assert!(body["root"].is_array());
    assert!(body["target_dir"].is_array());
    let mut keys: Vec<_> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "digest",
            "format_version",
            "intent",
            "part",
            "previous",
            "root",
            "target_dir",
            "token",
        ]
    );
    assert!(!root.path.join("echo/state").exists());
    assert!(!root.path.join("echo/transactions").exists());

    fs::write(slot.join("download.json.tmp"), b"partial replace").unwrap();
    let reopened = root.reopen();
    let mut resumed = reopened.stage(&intent).unwrap();
    let mut resumed_prefix = resumed.restore().unwrap().unwrap();
    assert_eq!(resumed_prefix.offset, PREFIX as u64);
    assert_eq!(resumed_prefix.token, "v1");
    assert_eq!(fs::read(&data).unwrap(), &AUDIO[..PREFIX]);
    resumed.write_all(&AUDIO[PREFIX..]).unwrap();
    resumed_prefix.hasher.update(&AUDIO[PREFIX..]);
    resumed_prefix.offset = AUDIO.len() as u64;
    resumed_prefix.token = "v1".into();
    resumed.persist(&resumed_prefix).unwrap();
    resumed.publish().unwrap();
    resumed.verify().unwrap();
    fs::write(slot.join("download.json.tmp"), b"stale after publish").unwrap();
    drop(resumed);
    reopened
        .complete(intent.root, intent.operation, &intent.batch_digest)
        .unwrap();

    assert_eq!(fs::read(root.path.join("media/new.wav")).unwrap(), AUDIO);
    assert!(!slot.exists());
    assert!(!root.path.join("echo/state").exists());
    assert!(!root.path.join("echo/transactions").exists());
}

#[test]
fn damaged_receipt_or_prefix_redoes_only_that_file() {
    for damage in [
        "truncated",
        "bad_json",
        "bad_checksum",
        "wrong_version",
        "bad_prefix",
        "missing_receipt",
        "missing_part",
    ] {
        let root = Root::new();
        let intent = root.intent(AUDIO);
        let slot = root.slot(&intent);
        let receipt = slot.join("download.json");
        let data = slot.join("download.part");
        persist_prefix(&root.files, &intent, AUDIO, PREFIX);
        match damage {
            "truncated" => {
                let raw = fs::read(&receipt).unwrap();
                fs::write(&receipt, &raw[..raw.len() / 2]).unwrap();
            }
            "bad_json" => fs::write(&receipt, b"not-json").unwrap(),
            "bad_checksum" => {
                let (_, body): (String, serde_json::Value) =
                    serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
                fs::write(
                    &receipt,
                    serde_json::to_vec(&(Digest::of(b"bad").to_string(), body)).unwrap(),
                )
                .unwrap();
            }
            "wrong_version" => rewrite_receipt_version(&receipt, &intent, 99),
            "bad_prefix" => {
                let mut bytes = fs::read(&data).unwrap();
                bytes[0] ^= 0xff;
                fs::write(&data, bytes).unwrap();
            }
            "missing_receipt" => fs::remove_file(&receipt).unwrap(),
            _ => fs::remove_file(&data).unwrap(),
        }
        let reopened = root.reopen();
        let mut resumed = reopened.stage(&intent).unwrap();
        let mut resumed_prefix = resumed.restore().unwrap().unwrap();
        assert_eq!(resumed_prefix.offset, 0, "{damage}");
        assert!(resumed_prefix.token.is_empty(), "{damage}");
        resumed.write_all(AUDIO).unwrap();
        resumed_prefix.hasher.update(AUDIO);
        resumed_prefix.offset = AUDIO.len() as u64;
        resumed_prefix.token = "v1".into();
        resumed.persist(&resumed_prefix).unwrap();
        resumed.publish().unwrap();
        resumed.verify().unwrap();
        drop(resumed);
        reopened
            .complete(intent.root, intent.operation, &intent.batch_digest)
            .unwrap();
        assert_eq!(fs::read(root.path.join("media/new.wav")).unwrap(), AUDIO);
        assert!(!slot.exists());
        assert!(!root.path.join("echo/state").exists());
        assert!(!root.path.join("echo/transactions").exists());
    }
}

#[test]
fn wrong_ownership_is_preserved_and_resource_space_change_restarts() {
    let root = Root::new();
    let intent = root.intent(AUDIO);
    let slot = root.slot(&intent);
    let receipt = slot.join("download.json");
    let data = slot.join("download.part");
    persist_prefix(&root.files, &intent, AUDIO, PREFIX);
    let saved_receipt = fs::read(&receipt).unwrap();
    let saved_data = fs::read(&data).unwrap();

    let other = DownloadIntent {
        destination: DurableResource {
            relative_path: "media/other.wav".into(),
            ..intent.destination.clone()
        },
        ..intent.clone()
    };
    assert!(root.files.stage(&other).is_err());
    assert_eq!(fs::read(&receipt).unwrap(), saved_receipt);
    assert_eq!(fs::read(&data).unwrap(), saved_data);
    assert!(!root.path.join("media/other.wav").exists());

    let rotated = DownloadIntent {
        resource_space: Uuid::new_v4(),
        ..intent
    };
    let reopened = root.reopen();
    let mut resumed = reopened.stage(&rotated).unwrap();
    let mut resumed_prefix = resumed.restore().unwrap().unwrap();
    assert_eq!(resumed_prefix.offset, 0);
    assert!(resumed_prefix.token.is_empty());
    assert_eq!(fs::read(&data).unwrap(), Vec::<u8>::new());
    resumed.write_all(AUDIO).unwrap();
    resumed_prefix.hasher.update(AUDIO);
    resumed_prefix.offset = AUDIO.len() as u64;
    resumed_prefix.token = "v1".into();
    resumed.persist(&resumed_prefix).unwrap();
    resumed.publish().unwrap();
    resumed.verify().unwrap();
    drop(resumed);
    reopened
        .complete(rotated.root, rotated.operation, &rotated.batch_digest)
        .unwrap();
    assert_eq!(fs::read(root.path.join("media/new.wav")).unwrap(), AUDIO);
    assert!(!slot.exists());
}

#[cfg(unix)]
#[test]
fn symlinked_receipt_is_not_followed_or_overwritten() {
    let root = Root::new();
    let intent = root.intent(AUDIO);
    let slot = root.slot(&intent);
    let receipt = slot.join("download.json");
    persist_prefix(&root.files, &intent, AUDIO, PREFIX);
    let outside = root.path.join("outside.json");
    fs::write(&outside, b"foreign").unwrap();
    fs::remove_file(&receipt).unwrap();
    std::os::unix::fs::symlink(&outside, &receipt).unwrap();
    assert!(root.files.stage(&intent).is_err());
    assert_eq!(fs::read(&outside).unwrap(), b"foreign");
    assert_eq!(
        fs::read(slot.join("download.part")).unwrap(),
        &AUDIO[..PREFIX]
    );
}
