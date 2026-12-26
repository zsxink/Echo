//! Read-only full verification and targeted missing-original inspection.
//! Inspection may identify a trusted local original that can repair a missing
//! remote object, but never enters maintenance, rotates the resource space or
//! writes the catalog. Exclusive maintenance repair belongs to task 4.11.
use super::compare::{self, Amount, JoinConflict, JoinOptions, JoinPending};
use super::manifest::{active_scope, LocalManifest};
use super::remote::RemoteManifest;
use super::JoinError;
use crate::application::object_store::identity::Evidence;
use crate::application::object_store::Catalog;
use crate::application::ports::object_store::{ContentStore, Start, StoreError};
use crate::domain::library::LibraryRelativePath;
use crate::domain::object_store::identity::{Audio, IdentityMap, Status};
use crate::domain::object_store::{Digest, ObjectKey, Record, Resource, ResourceKind};
use std::io::Read;
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MissingLocalOriginal {
    pub local: Uuid,
    pub digest: Digest,
    pub audio: Option<Audio>,
    pub path: LibraryRelativePath,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocalOriginalState {
    Present,
    Missing,
    Corrupt,
    Uncertain,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemoteOriginalState {
    Present,
    Missing,
    Corrupt,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RepairAction {
    ReuseExisting,
    UploadTrustedLocal,
    None,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepairInspection {
    pub shared: Uuid,
    pub audio: Audio,
    pub local: Option<Uuid>,
    pub local_state: LocalOriginalState,
    pub remote_state: RemoteOriginalState,
    pub trusted: bool,
    pub can_repair: bool,
    pub action: RepairAction,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FullCheckReport {
    pub reuse: Amount,
    pub upload_candidates: Vec<Uuid>,
    pub download_candidates: Vec<Uuid>,
    pub conflicts: Vec<JoinConflict>,
    pub pending: Vec<JoinPending>,
    pub missing_local: Vec<MissingLocalOriginal>,
    pub missing_remote: Vec<Digest>,
    pub corrupt_remote: Vec<Digest>,
    pub complete: bool,
    pub remote_version: u64,
}

impl super::execute::Join<'_> {
    /// Full verification reuses trusted local digests and remote resource
    /// references, reports every difference and never infers deletion from a
    /// missing original.
    ///
    /// # Errors
    /// Rejects unreadable evidence, a damaged catalog or an invalid binding.
    pub fn full_check(
        &self,
        evidence: &Evidence,
        options: &JoinOptions,
    ) -> Result<FullCheckReport, JoinError> {
        let preview = compare::build(self.control, self.root, self.version, evidence, options)?;
        let replay = self
            .control
            .durability()
            .ok_or_else(|| JoinError::Invalid("library durability is unavailable".into()))?
            .recover(self.root)?;
        let manifest = LocalManifest::read(&replay, evidence)?;
        let catalog = Catalog::load(self.version)?;
        let remote = RemoteManifest::read(&catalog)?;
        let mut missing_local = Vec::new();
        for (&local, song) in &manifest.songs {
            let mut missing = song.evidence != super::manifest::EvidenceState::Verified;
            if !missing {
                match self.originals.open(self.root, &song.record.media_path) {
                    Ok(Some(mut source)) => {
                        if read_audio(source.as_mut()).ok() != song.audio {
                            missing = true;
                        }
                    }
                    Ok(None) | Err(_) => missing = true,
                }
            }
            if missing {
                missing_local.push(MissingLocalOriginal {
                    local,
                    digest: song.digest,
                    audio: song.audio,
                    path: song.record.media_path.clone(),
                });
            }
        }
        let mut missing_remote = Vec::new();
        let mut corrupt_remote = Vec::new();
        let mut checked = std::collections::BTreeSet::new();
        for resource in remote.resources.values() {
            if resource.kind != ResourceKind::Audio || !checked.insert(resource.digest) {
                continue;
            }
            match check_remote(self.content, resource) {
                RemoteOriginalState::Present => (),
                RemoteOriginalState::Missing => missing_remote.push(resource.digest),
                RemoteOriginalState::Corrupt | RemoteOriginalState::Unknown => {
                    corrupt_remote.push(resource.digest);
                }
            }
        }
        let complete = preview.uploads.is_empty()
            && preview.downloads.is_empty()
            && preview.pending.is_empty()
            && preview.conflicts.is_empty()
            && missing_local.is_empty()
            && missing_remote.is_empty()
            && corrupt_remote.is_empty()
            && remote.complete();
        Ok(FullCheckReport {
            reuse: preview.reuse,
            upload_candidates: preview.uploads.iter().map(|item| item.local).collect(),
            download_candidates: preview.downloads.iter().map(|item| item.shared).collect(),
            conflicts: preview.conflicts,
            pending: preview.pending,
            missing_local,
            missing_remote,
            corrupt_remote,
            complete,
            remote_version: remote.head.version,
        })
    }

    /// Inspect one song's remote object and trusted local original for a
    /// targeted repair decision. This method is read-only; exclusive
    /// maintenance repair is intentionally left to task 4.11.
    ///
    /// # Errors
    /// Rejects an unknown shared song, damaged catalog or invalid binding.
    pub fn inspect_repair(
        &self,
        shared: Uuid,
        evidence: &Evidence,
    ) -> Result<RepairInspection, JoinError> {
        let replay = self
            .control
            .durability()
            .ok_or_else(|| JoinError::Invalid("library durability is unavailable".into()))?
            .recover(self.root)?;
        let manifest = LocalManifest::read(&replay, evidence)?;
        let catalog = Catalog::load(self.version)?;
        let remote = RemoteManifest::read(&catalog)?;
        let remote_song = remote
            .songs
            .get(&shared)
            .ok_or_else(|| JoinError::Invalid("shared song is absent".into()))?;
        let audio = remote_song.audio;
        let Some(Record::Resource { resource }) = catalog.get(ObjectKey::resource(audio.digest))
        else {
            return Err(JoinError::Invalid("audio resource is absent".into()));
        };
        let remote_state = check_remote(self.content, resource);
        let mut local = None;
        let mut local_state = LocalOriginalState::Missing;
        let mut trusted = false;
        if let Some(scope) = active_scope(&replay)? {
            if let Some(map) = IdentityMap::read(self.root, scope, replay.states())? {
                if let Some(mapping) = map.by_shared(shared).copied() {
                    local = Some(mapping.local);
                    if mapping.status == Status::Confirmed && mapping.audio == audio {
                        if let Some(song) = manifest.songs.get(&mapping.local) {
                            let verified = song.evidence
                                == super::manifest::EvidenceState::Verified
                                && song.audio == Some(audio);
                            match self.originals.open(self.root, &song.record.media_path) {
                                Ok(Some(mut source)) => {
                                    let actual = read_audio(source.as_mut());
                                    match actual {
                                        Ok(actual) if actual == audio => {
                                            local_state = LocalOriginalState::Present;
                                            trusted = verified;
                                        }
                                        Ok(_) => local_state = LocalOriginalState::Corrupt,
                                        Err(()) => local_state = LocalOriginalState::Uncertain,
                                    }
                                }
                                Ok(None) => local_state = LocalOriginalState::Missing,
                                Err(_) => local_state = LocalOriginalState::Uncertain,
                            }
                        }
                    } else {
                        local_state = LocalOriginalState::Uncertain;
                    }
                }
            }
        }
        let (action, can_repair) = match remote_state {
            RemoteOriginalState::Present => (RepairAction::ReuseExisting, false),
            RemoteOriginalState::Missing | RemoteOriginalState::Corrupt
                if trusted && local_state == LocalOriginalState::Present =>
            {
                (RepairAction::UploadTrustedLocal, true)
            }
            RemoteOriginalState::Missing
            | RemoteOriginalState::Corrupt
            | RemoteOriginalState::Unknown => (RepairAction::None, false),
        };
        Ok(RepairInspection {
            shared,
            audio,
            local,
            local_state,
            remote_state,
            trusted,
            can_repair,
            action,
        })
    }
}

fn check_remote(content: &dyn ContentStore, resource: &Resource) -> RemoteOriginalState {
    match content.open(resource, Start::Beginning) {
        Ok(mut stream) => match read_audio(stream.reader.as_mut()) {
            Ok(audio) if audio.digest == resource.digest && audio.byte_len == resource.byte_len => {
                RemoteOriginalState::Present
            }
            Ok(_) | Err(()) => RemoteOriginalState::Corrupt,
        },
        Err(StoreError::Missing) => RemoteOriginalState::Missing,
        Err(StoreError::Invalid) => RemoteOriginalState::Corrupt,
        Err(_) => RemoteOriginalState::Unknown,
    }
}

fn read_audio(reader: &mut dyn Read) -> Result<Audio, ()> {
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = reader.read(&mut buffer).map_err(|_| ())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        total = total.checked_add(read as u64).ok_or(())?;
    }
    let digest = hasher
        .finalize()
        .to_hex()
        .as_str()
        .parse()
        .map_err(|_| ())?;
    Ok(Audio {
        digest,
        byte_len: total,
    })
}
