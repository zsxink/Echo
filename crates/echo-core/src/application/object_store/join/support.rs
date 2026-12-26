//! Shared read-only helpers for join comparison and publication planning.
use super::JoinError;
use crate::application::object_store::identity::Evidence;
use crate::application::ports::object_store::{ContentStore, Start, StoreError};
use crate::application::ports::LibraryDurabilityPort;
use crate::domain::library::{LibraryRelativePath, OverrideRecord, PlayStatsRecord};
use crate::domain::object_store::journal::Scope;
use crate::domain::object_store::{Counter, Digest, ObjectKey, Record, Resource};
use crate::{LibraryRootId, RelativeMediaPath};
use std::collections::BTreeSet;
use std::io::Read;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Uploaded {
    Reused,
    Created,
}

/// Convert a local `media/...` path into the shared relative media path.
///
/// # Errors
/// Rejects a local path outside `media/` or an unsafe relative path.
pub fn shared_path_for_local(path: &LibraryRelativePath) -> Result<RelativeMediaPath, JoinError> {
    let value = path
        .as_str()
        .strip_prefix("media/")
        .ok_or_else(|| JoinError::Invalid("local song path is outside media/".into()))?;
    RelativeMediaPath::new(value)
        .map_err(|_| JoinError::Invalid("local song path is not a relative media path".into()))
}

/// Convert a shared relative media path into the local `media/...` path.
///
/// # Errors
/// Rejects a remote path that cannot become a valid library-relative path.
pub fn media_path_for_remote(path: &RelativeMediaPath) -> Result<LibraryRelativePath, JoinError> {
    LibraryRelativePath::new(&format!("media/{}", path.normalized()))
        .map_err(|_| JoinError::Invalid("remote song path cannot become a local media path".into()))
}

/// Filesystem-semantic identity key for a relative media path.
///
/// # Errors
/// Rejects an unsafe local media path.
pub fn path_identity(path: &str) -> Result<String, JoinError> {
    RelativeMediaPath::new(path)
        .map(|path| path.identity_key().to_owned())
        .map_err(|_| JoinError::Invalid("unsafe local media path".into()))
}

/// Allocate a safe local path for a downloaded original, renaming on collision.
///
/// # Errors
/// Rejects an unsafe desired path or exhausting the numbered fallbacks.
pub fn safe_local_path(
    desired: &LibraryRelativePath,
    occupied: &mut BTreeSet<String>,
) -> Result<(LibraryRelativePath, bool), JoinError> {
    let desired_key = path_identity(desired.as_str())?;
    if occupied.insert(desired_key) {
        return Ok((desired.clone(), false));
    }
    let (stem, extension) = match desired.as_str().rsplit_once('.') {
        Some((stem, extension)) if !extension.is_empty() && !stem.ends_with('/') => {
            (stem, Some(extension))
        }
        _ => (desired.as_str(), None),
    };
    for index in 2..=100_000u32 {
        let candidate = extension.map_or_else(
            || format!("{stem} ({index})"),
            |extension| format!("{stem} ({index}).{extension}"),
        );
        let Ok(path) = LibraryRelativePath::new(&candidate) else {
            continue;
        };
        let key = path_identity(path.as_str())?;
        if occupied.insert(key) {
            return Ok((path, true));
        }
    }
    Err(JoinError::Invalid(
        "could not allocate a safe local media path".into(),
    ))
}

#[must_use]
pub fn free_local_id(shared: Uuid, occupied: &BTreeSet<Uuid>) -> Uuid {
    if !shared.is_nil() && !occupied.contains(&shared) {
        return shared;
    }
    for index in 0..100_000u32 {
        let candidate = Uuid::new_v5(&shared, format!("echo.join.local.{index}").as_bytes());
        if !candidate.is_nil() && !occupied.contains(&candidate) {
            return candidate;
        }
    }
    Uuid::new_v4()
}

pub fn evidence_fingerprint(evidence: &Evidence) -> Digest {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"verified");
    for (id, audio) in &evidence.verified {
        bytes.extend_from_slice(id.as_bytes());
        bytes.extend_from_slice(audio.digest.to_string().as_bytes());
        bytes.extend_from_slice(&audio.byte_len.to_le_bytes());
    }
    bytes.extend_from_slice(b"uncertain");
    for id in &evidence.uncertain {
        bytes.extend_from_slice(id.as_bytes());
    }
    Digest::of(&bytes)
}

#[must_use]
pub fn audio_mime(path: &LibraryRelativePath) -> String {
    let extension = path
        .as_str()
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    match extension.as_deref() {
        Some("mp3") => "audio/mpeg".into(),
        Some("wav") => "audio/wav".into(),
        Some("m4a" | "mp4") => "audio/mp4".into(),
        Some("ogg" | "oga") => "audio/ogg".into(),
        Some("aac") => "audio/aac".into(),
        _ => "audio/flac".into(),
    }
}

pub fn operation_id(scope: Scope, record: &Record) -> Result<Uuid, JoinError> {
    let bytes = serde_json::to_vec(&(scope, ObjectKey::of(record), record))
        .map_err(|_| JoinError::Invalid("record cannot be encoded for operation id".into()))?;
    Ok(Uuid::new_v5(
        &scope.local.as_uuid(),
        Digest::of(&bytes).to_string().as_bytes(),
    ))
}

/// Translate one local playback record into a shared writer counter. Only a
/// record authored entirely by this device's own bucket is attributable; any
/// other bucket has an unknown origin and must not be added to shared totals.
pub fn local_counters(stats: &PlayStatsRecord, writer_id: Uuid) -> Vec<Counter> {
    let own = stats.updated_by_device_id.as_uuid();
    let positive: Vec<_> = stats
        .by_device
        .iter()
        .filter(|(_, count)| **count > 0)
        .collect();
    if positive.is_empty() || positive.iter().any(|(bucket, _)| **bucket != own) {
        return Vec::new();
    }
    positive
        .into_iter()
        .map(|(_, count)| Counter {
            writer_id,
            count: *count,
        })
        .collect()
}

/// Resolve shared lyrics text from the immutable local asset, falling back to
/// the already-captured local override when the asset is not present yet.
pub fn lyrics_text(
    durability: &dyn LibraryDurabilityPort,
    root: LibraryRootId,
    digest: Option<Digest>,
    local: Option<&OverrideRecord>,
) -> Option<String> {
    let digest = digest?;
    if let Ok(Some(bytes)) = durability.read_asset(root, &digest.to_string()) {
        if Digest::of(&bytes) == digest {
            if let Ok(text) = String::from_utf8(bytes) {
                return Some(text);
            }
        }
    }
    let text = local?.lyrics_text.as_ref()?;
    (Digest::of(text.as_bytes()) == digest).then(|| text.clone())
}

pub fn ensure_uploaded(
    content: &dyn ContentStore,
    resource: &Resource,
    source: &mut dyn Read,
) -> Result<Uploaded, StoreError> {
    match content.open(resource, Start::Beginning) {
        Ok(mut stream) => verify_stream(stream.reader.as_mut(), resource),
        Err(StoreError::Missing) => {
            content.create(resource, source)?;
            Ok(Uploaded::Created)
        }
        Err(error) => Err(error),
    }
}

fn verify_stream(reader: &mut dyn Read, resource: &Resource) -> Result<Uploaded, StoreError> {
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|_| StoreError::Unavailable)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        total = total.checked_add(read as u64).ok_or(StoreError::Invalid)?;
    }
    let hash = hasher.finalize().to_hex().to_string();
    if total != resource.byte_len || hash != resource.digest.to_string() {
        return Err(StoreError::Invalid);
    }
    Ok(Uploaded::Reused)
}
