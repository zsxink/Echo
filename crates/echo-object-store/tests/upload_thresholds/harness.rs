//! Isolated `RustFS` harness for the explicit upload threshold acceptance:
//! scoped clients, checkpoint control, deterministic files, readback checks
//! and bounded cleanup. Secrets and signed URLs never leave this module.
use super::measure::{absolute_peak, peak_delta, reset_peak, ReadCounts, Strategy};
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_core::application::ports::object_store::{ContentStore, Start, StoreError, StoreResult};
use echo_core::domain::object_store::{Digest, Resource, ResourceKind};
use echo_object_store::{
    S3Client, UploadCheckpoint, UploadCheckpointFile, UploadControl, UploadOutcome, UploadPolicy,
};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::{NamedTempFile, TempDir};
use uuid::Uuid;

#[path = "../support/rustfs.rs"]
pub mod rustfs;

use rustfs::TestEnvironment;

pub struct Harness {
    pub env: TestEnvironment,
    pub prefix: String,
    pub writer: S3Client,
    pub cleanup: S3Client,
    temp: TempDir,
    cleaned: bool,
}

#[derive(Debug, Default)]
pub struct Residual {
    pub objects: Vec<String>,
    pub uploads: Vec<String>,
}

impl Residual {
    pub const fn is_empty(&self) -> bool {
        self.objects.is_empty() && self.uploads.is_empty()
    }
}

impl Harness {
    pub fn connect() -> Self {
        let env = TestEnvironment::load();
        let prefix = format!("thresholds-{}", Uuid::new_v4());
        let (mut writer, cleanup) = env.clients(&prefix);
        let capabilities = writer
            .verify_transfer_contract(&cleanup)
            .expect("isolated RustFS transfer contract");
        assert!(
            !capabilities.writer_may_delete_claims,
            "expected restricted writer credential"
        );
        let temp = tempfile::tempdir().expect("create threshold temp dir");
        let harness = Self {
            env,
            prefix,
            writer,
            cleanup,
            temp,
            cleaned: false,
        };
        let residual = harness.clean();
        assert!(
            residual.is_empty(),
            "test scope was not empty after contract verification: {residual:?}"
        );
        harness
    }

    pub fn temp_path(&self, label: &str) -> PathBuf {
        self.temp
            .path()
            .join(format!("{label}-{}.bin", Uuid::new_v4()))
    }

    pub fn clean(&self) -> Residual {
        clean_scope(&self.cleanup)
    }

    pub fn finish(&mut self) {
        let residual = self.clean();
        assert!(
            residual.is_empty(),
            "residual objects/uploads after test: {residual:?}"
        );
        self.cleaned = true;
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if !self.cleaned {
            match try_clean_scope(&self.cleanup) {
                Ok(residual) if !residual.is_empty() => {
                    println!(
                        "residual under isolated test prefix after panic: objects={:?} uploads={:?}",
                        residual.objects, residual.uploads
                    );
                }
                Ok(_) => {}
                Err(error) => {
                    println!("scoped cleanup failed after panic: {error:?}");
                }
            }
        }
    }
}

/// Delete only objects and abort only uploads under the harness's random
/// prefix, then verify both listings are empty. The cleanup client is bound
/// to that prefix by the endpoint, so no unknown key can be touched.
pub fn clean_scope(cleanup: &S3Client) -> Residual {
    try_clean_scope(cleanup).unwrap_or_else(|error| panic!("scoped cleanup failed: {error:?}"))
}

fn try_clean_scope(cleanup: &S3Client) -> StoreResult<Residual> {
    let mut last_error = None;
    let mut residual = Residual::default();
    for attempt in 0..10 {
        match clean_pass(cleanup) {
            Ok(next) => {
                residual = next;
                last_error = None;
                if residual.is_empty() {
                    return Ok(residual);
                }
            }
            Err(error) => last_error = Some(error),
        }
        if attempt < 9 {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    last_error.map_or(Ok(residual), Err)
}

fn clean_pass(cleanup: &S3Client) -> StoreResult<Residual> {
    for object in cleanup.list_objects("")? {
        match cleanup.delete_object(&object.key, &object.token) {
            Ok(()) | Err(StoreError::Missing) => {}
            Err(error) => return Err(error),
        }
    }
    for upload in cleanup.list_multipart_uploads("")? {
        cleanup.abort_multipart_upload(&upload.key, &upload.upload_id)?;
    }
    Ok(Residual {
        objects: cleanup
            .list_objects("")?
            .into_iter()
            .map(|object| object.key)
            .collect(),
        uploads: cleanup
            .list_multipart_uploads("")?
            .into_iter()
            .map(|upload| upload.key)
            .collect(),
    })
}

pub fn active_uploads(cleanup: &S3Client) -> usize {
    cleanup
        .list_multipart_uploads("")
        .expect("list scoped multipart uploads")
        .len()
}

pub fn resource(digest: Digest, byte_len: usize) -> Resource {
    Resource {
        digest,
        byte_len: u64::try_from(byte_len).expect("file length fits u64"),
        resource_space_id: Uuid::new_v4(),
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![Uuid::new_v4()],
    }
}

fn pattern(seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut pattern = vec![0_u8; 64 * 1024];
    for index in (0..pattern.len()).step_by(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        pattern[index..index + 8].copy_from_slice(&state.to_le_bytes());
    }
    pattern
}

/// Stream a deterministic file to disk and return its BLAKE3 digest without
/// keeping the file body in the measurement baseline.
pub fn write_file(path: &Path, byte_len: usize, seed: u64) -> Digest {
    let pattern = pattern(seed);
    let mut buffer = vec![0_u8; 256 * 1024];
    for chunk in buffer.chunks_exact_mut(pattern.len()) {
        chunk.copy_from_slice(&pattern);
    }
    let mut file = File::create(path).expect("create test source file");
    let mut hasher = blake3::Hasher::new();
    let mut remaining = byte_len;
    while remaining > 0 {
        let take = remaining.min(buffer.len());
        file.write_all(&buffer[..take]).expect("write test source");
        hasher.update(&buffer[..take]);
        remaining -= take;
    }
    drop(file);
    hasher
        .finalize()
        .to_hex()
        .to_string()
        .parse()
        .expect("valid blake3 digest")
}

/// Replace the path with a new inode and new bytes of the same length.
pub fn replace_file(path: &Path, byte_len: usize, seed: u64) -> Digest {
    let replacement = NamedTempFile::new_in(path.parent().expect("source parent"))
        .expect("create replacement source");
    let digest = write_file(replacement.path(), byte_len, seed);
    replacement.persist(path).expect("replace source path");
    digest
}

pub fn verify_remote(client: &S3Client, resource: &Resource) -> StoreResult<u64> {
    let mut stream = client.open(resource, Start::Beginning)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let read = stream
            .reader
            .read(&mut buffer)
            .map_err(|_| StoreError::Unavailable)?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > resource.byte_len {
            return Err(StoreError::Invalid);
        }
        hasher.update(&buffer[..read]);
    }
    if total != resource.byte_len
        || hasher.finalize().to_hex().as_str() != resource.digest.to_string()
    {
        return Err(StoreError::Invalid);
    }
    Ok(total)
}

pub fn object_absent(client: &S3Client, resource: &Resource) -> bool {
    matches!(
        client.open(resource, Start::Beginning),
        Err(StoreError::Missing)
    )
}

pub struct TrialControl {
    pub file: UploadCheckpointFile,
    pub stop: Option<StoreError>,
    pub stop_after_part: Option<usize>,
    pub on_part: Option<Box<dyn FnMut(usize)>>,
    pub part_size: Option<usize>,
    pub max_parts_saved: usize,
    pub saves: usize,
}

impl TrialControl {
    pub fn new(path: PathBuf) -> Self {
        Self {
            file: UploadCheckpointFile::new(path),
            stop: None,
            stop_after_part: None,
            on_part: None,
            part_size: None,
            max_parts_saved: 0,
            saves: 0,
        }
    }

    pub const fn with_stop_after(mut self, parts: usize) -> Self {
        self.stop_after_part = Some(parts);
        self
    }

    pub fn with_on_part(mut self, callback: impl FnMut(usize) + 'static) -> Self {
        self.on_part = Some(Box::new(callback));
        self
    }

    pub fn strategy(&self, file_len: u64) -> Strategy {
        self.part_size.map_or(Strategy::SinglePut, |part_size| {
            let parts = file_len.div_ceil(u64::try_from(part_size).unwrap_or(u64::MAX));
            Strategy::Multipart {
                part_size,
                parts: usize::try_from(parts).unwrap_or(usize::MAX),
            }
        })
    }
}

fn checkpoint_shape(checkpoint: &UploadCheckpoint) -> (usize, usize) {
    let value = serde_json::to_value(checkpoint).expect("serialize checkpoint shape");
    let part_size = value["part_size"].as_u64().expect("checkpoint part_size");
    let parts = value["parts"].as_array().expect("checkpoint parts").len();
    (
        usize::try_from(part_size).expect("part size fits usize"),
        parts,
    )
}

impl UploadControl for TrialControl {
    fn check(&mut self) -> StoreResult<()> {
        self.stop.map_or(Ok(()), Err)
    }

    fn load(&mut self) -> StoreResult<Option<UploadCheckpoint>> {
        self.file.load()
    }

    fn replace(&mut self, checkpoint: Option<&UploadCheckpoint>) -> StoreResult<()> {
        let Some(checkpoint) = checkpoint else {
            return self.file.replace(None);
        };
        let (part_size, parts) = checkpoint_shape(checkpoint);
        self.file.replace(Some(checkpoint))?;
        self.saves = self.saves.saturating_add(1);
        self.part_size = Some(part_size);
        self.max_parts_saved = self.max_parts_saved.max(parts);
        if let Some(callback) = self.on_part.as_mut() {
            callback(parts);
        }
        if self.stop_after_part == Some(parts) {
            self.stop_after_part = None;
            self.stop = Some(StoreError::Unavailable);
        }
        Ok(())
    }
}

pub fn read_checkpoint(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).expect("read private checkpoint"))
        .expect("parse private checkpoint")
}

pub struct Attempt {
    pub result: StoreResult<UploadOutcome>,
    pub elapsed: Duration,
    pub peak_delta: usize,
    pub peak_absolute: usize,
    pub reads: ReadCounts,
}

pub fn run_attempt(
    client: &S3Client,
    resource: &Resource,
    path: &Path,
    policy: UploadPolicy,
    control: &mut TrialControl,
) -> Attempt {
    let accounting = client.read_accounting();
    let before = ReadCounts::snapshot(accounting);
    let baseline = reset_peak();
    let start = Instant::now();
    let result = client.upload_file(resource, path, policy, control);
    let elapsed = start.elapsed();
    let peak_delta = peak_delta(baseline);
    let peak_absolute = absolute_peak();
    let reads = ReadCounts::snapshot(accounting).delta(before);
    Attempt {
        result,
        elapsed,
        peak_delta,
        peak_absolute,
        reads,
    }
}

pub const fn policy_for(threshold_mib: usize, part_mib: usize) -> UploadPolicy {
    UploadPolicy {
        single_put_limit: (threshold_mib * super::measure::MIB) as u64,
        part_size: part_mib * super::measure::MIB,
    }
}
