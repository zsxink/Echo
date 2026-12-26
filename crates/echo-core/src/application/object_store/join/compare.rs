//! Strictly read-only comparison of local directory evidence and the verified
//! remote catalog. Preview never writes mappings, media or business pages.
use super::manifest::{active_scope, EvidenceState, LocalManifest};
use super::remote::RemoteManifest;
use super::support::{
    evidence_fingerprint, free_local_id, media_path_for_remote, path_identity, safe_local_path,
    shared_path_for_local,
};
use super::JoinError;
use crate::application::object_store::identity::Evidence;
use crate::application::object_store::Catalog;
use crate::application::ports::object_store::VersionStore;
use crate::application::ports::ControlPlanePort;
use crate::domain::library::durability::LibraryReplay;
use crate::domain::library::LibraryRelativePath;
use crate::domain::object_store::identity::{Audio, IdentityMap, Status};
use crate::domain::object_store::{Digest, Mode, ResourceKind};
use crate::{LibraryRootId, RelativeMediaPath};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Provenance {
    #[default]
    LocalLibrary,
    UnverifiedBackup,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JoinOptions {
    pub provenance: Provenance,
    pub available_bytes: Option<u64>,
}

impl Default for JoinOptions {
    fn default() -> Self {
        Self {
            provenance: Provenance::LocalLibrary,
            available_bytes: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Amount {
    pub items: usize,
    pub bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UploadItem {
    pub local: Uuid,
    pub shared: Uuid,
    pub audio: Audio,
    pub path: RelativeMediaPath,
    pub(crate) media_path: LibraryRelativePath,
    pub(crate) added_at: u64,
    pub(crate) title: Option<String>,
    pub(crate) artist: Option<String>,
    pub(crate) album: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadItem {
    pub shared: Uuid,
    pub local: Uuid,
    pub audio: Audio,
    pub remote_path: RelativeMediaPath,
    pub local_path: LibraryRelativePath,
    pub renamed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkItem {
    pub local: Uuid,
    pub shared: Uuid,
    pub audio: Audio,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JoinConflict {
    AmbiguousAudio {
        digest: Digest,
        local: Vec<Uuid>,
        remote: Vec<Uuid>,
    },
    PathCollision {
        path: String,
        local: Option<Uuid>,
        remote: Uuid,
    },
    DigestLengthMismatch {
        digest: Digest,
        local: u64,
        remote: u64,
    },
    TerminatedIdentity {
        local: Option<Uuid>,
        shared: Uuid,
    },
    MappingConflict {
        local: Uuid,
        shared: Uuid,
        reason: String,
    },
    UuidCollision {
        id: Uuid,
        local_digest: Digest,
        remote_digest: Digest,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JoinPending {
    AwaitInitialCompletion,
    MissingLocalOriginal { local: Uuid },
    UncertainLocalOriginal { local: Uuid },
    UntrustedLocalOnly { local: Uuid },
    UntrustedRemoteOnly { shared: Uuid },
    UntrustedMatch { local: Uuid, shared: Uuid },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreviewState {
    pub(crate) directory: Option<(u64, String)>,
    pub(crate) remote_token: String,
    pub(crate) remote_version: u64,
    pub(crate) remote_publish_id: Uuid,
    pub(crate) remote_generation: u64,
    pub(crate) evidence: Digest,
    pub(crate) available: Option<u64>,
    pub(crate) required: u64,
    pub(crate) provenance: Provenance,
    pub(crate) plan: Digest,
}

#[derive(Clone, Debug)]
pub struct JoinPreview {
    pub reuse: Amount,
    pub upload: Amount,
    pub download: Amount,
    pub uploads: Vec<UploadItem>,
    pub downloads: Vec<DownloadItem>,
    pub links: Vec<LinkItem>,
    pub conflicts: Vec<JoinConflict>,
    pub pending: Vec<JoinPending>,
    pub available_bytes: Option<u64>,
    pub required_bytes: u64,
    pub fits: bool,
    pub remote_version: u64,
    pub remote_publish_id: Uuid,
    pub remote_generation: u64,
    pub initial_complete: bool,
    pub awaiting_initial_completion: bool,
    pub provenance: Provenance,
    pub(crate) local_songs: usize,
    pub(crate) state: PreviewState,
}

impl JoinPreview {
    #[must_use]
    pub fn space_gap(&self) -> u64 {
        self.available_bytes
            .map_or(0, |available| self.required_bytes.saturating_sub(available))
    }

    #[must_use]
    pub fn has_blocking_conflict(&self) -> bool {
        self.conflicts
            .iter()
            .any(|conflict| !matches!(conflict, JoinConflict::PathCollision { .. }))
    }

    #[must_use]
    pub fn requires_review(&self) -> bool {
        self.has_blocking_conflict()
            || self.pending.iter().any(|pending| {
                matches!(
                    pending,
                    JoinPending::UntrustedLocalOnly { .. }
                        | JoinPending::UntrustedRemoteOnly { .. }
                        | JoinPending::UntrustedMatch { .. }
                )
            })
    }

    #[must_use]
    pub const fn has_existing_local_songs(&self) -> bool {
        self.local_songs > 0
    }
}

struct Builder {
    manifest: LocalManifest,
    remote: RemoteManifest,
    map: Option<IdentityMap>,
    preview: JoinPreview,
    local_groups: BTreeMap<(Digest, u64), Vec<Uuid>>,
    remote_groups: BTreeMap<(Digest, u64), Vec<Uuid>>,
    handled_local: BTreeSet<Uuid>,
    handled_remote: BTreeSet<Uuid>,
    reuse_digests: BTreeMap<Digest, u64>,
    upload_digests: BTreeMap<Digest, u64>,
    download_digests: BTreeMap<Digest, u64>,
    local_paths: BTreeMap<String, Uuid>,
    occupied_paths: BTreeSet<String>,
    occupied_ids: BTreeSet<Uuid>,
    conflict_keys: BTreeSet<(Digest, Vec<Uuid>, Vec<Uuid>)>,
    bad_digests: BTreeSet<Digest>,
}

pub fn build(
    control: &dyn ControlPlanePort,
    root: LibraryRootId,
    store: &dyn VersionStore,
    evidence: &Evidence,
    options: &JoinOptions,
) -> Result<JoinPreview, JoinError> {
    let replay = control
        .durability()
        .ok_or_else(|| JoinError::Invalid("library durability is unavailable".into()))?
        .recover(root)?;
    let manifest = LocalManifest::read(&replay, evidence)?;
    let catalog = Catalog::load(store)?;
    let remote = RemoteManifest::read(&catalog)?;
    let active = active_scope(&replay)?;
    if let Some(scope) = active {
        if scope.shared != remote.head.library_id || scope.generation != remote.head.generation {
            return Err(JoinError::Invalid(
                "local directory is bound to another shared library".into(),
            ));
        }
    }
    if remote.head.mode == Mode::Maintenance {
        return Err(JoinError::Invalid(
            "shared library is in maintenance".into(),
        ));
    }
    let map = match active {
        Some(scope) => Some(
            IdentityMap::read(root, scope, replay.states())?
                .ok_or_else(|| JoinError::Invalid("bound identity map is unavailable".into()))?,
        ),
        None => None,
    };
    let initial_owner =
        active.is_some_and(|scope| scope.writer == remote.head.initial_publish.writer_id);
    let mut builder = Builder {
        manifest,
        remote,
        map,
        preview: JoinPreview {
            reuse: Amount::default(),
            upload: Amount::default(),
            download: Amount::default(),
            uploads: Vec::new(),
            downloads: Vec::new(),
            links: Vec::new(),
            conflicts: Vec::new(),
            pending: Vec::new(),
            available_bytes: options.available_bytes,
            required_bytes: 0,
            fits: true,
            remote_version: 0,
            remote_publish_id: Uuid::nil(),
            remote_generation: 0,
            initial_complete: false,
            awaiting_initial_completion: false,
            provenance: options.provenance,
            local_songs: 0,
            state: PreviewState {
                directory: None,
                remote_token: String::new(),
                remote_version: 0,
                remote_publish_id: Uuid::nil(),
                remote_generation: 0,
                evidence: Digest::of(&[]),
                available: options.available_bytes,
                required: 0,
                provenance: options.provenance,
                plan: Digest::of(&[]),
            },
        },
        local_groups: BTreeMap::new(),
        remote_groups: BTreeMap::new(),
        handled_local: BTreeSet::new(),
        handled_remote: BTreeSet::new(),
        reuse_digests: BTreeMap::new(),
        upload_digests: BTreeMap::new(),
        download_digests: BTreeMap::new(),
        local_paths: BTreeMap::new(),
        occupied_paths: BTreeSet::new(),
        occupied_ids: BTreeSet::new(),
        conflict_keys: BTreeSet::new(),
        bad_digests: BTreeSet::new(),
    };
    builder.prepare_groups()?;
    let awaiting = !builder.remote.complete() && !initial_owner;
    if awaiting && !builder.manifest.songs.is_empty() {
        builder.preview_partial_existing();
    } else if awaiting {
        builder.preview_partial_empty()?;
    } else if options.provenance == Provenance::UnverifiedBackup {
        builder.preview_untrusted()?;
    } else {
        builder.preview_trusted()?;
    }
    Ok(builder.finish(&replay, evidence, options))
}

impl Builder {
    fn prepare_groups(&mut self) -> Result<(), JoinError> {
        for (id, song) in &self.manifest.songs {
            self.occupied_ids.insert(*id);
            let key = path_identity(song.record.media_path.as_str())?;
            self.local_paths.insert(key.clone(), *id);
            self.occupied_paths.insert(key);
            if let Some(audio) = song.audio {
                if song.evidence == EvidenceState::Verified {
                    self.local_groups
                        .entry((audio.digest, audio.byte_len))
                        .or_default()
                        .push(*id);
                }
            }
        }
        for (&id, song) in &self.remote.songs {
            self.remote_groups
                .entry((song.audio.digest, song.audio.byte_len))
                .or_default()
                .push(id);
        }
        Ok(())
    }

    fn add_conflict(&mut self, conflict: JoinConflict) {
        match &conflict {
            JoinConflict::AmbiguousAudio {
                digest,
                local,
                remote,
            } => {
                if !self
                    .conflict_keys
                    .insert((*digest, local.clone(), remote.clone()))
                {
                    return;
                }
            }
            JoinConflict::DigestLengthMismatch { .. }
            | JoinConflict::PathCollision { .. }
            | JoinConflict::TerminatedIdentity { .. }
            | JoinConflict::MappingConflict { .. }
            | JoinConflict::UuidCollision { .. } => (),
        }
        self.preview.conflicts.push(conflict);
    }

    fn mark_reuse(&mut self, audio: Audio) {
        self.preview.reuse.items += 1;
        self.reuse_digests.insert(audio.digest, audio.byte_len);
    }

    fn preview_partial_existing(&mut self) {
        self.preview.awaiting_initial_completion = true;
        self.preview
            .pending
            .push(JoinPending::AwaitInitialCompletion);
        let ids: Vec<Uuid> = self.manifest.songs.keys().copied().collect();
        for id in ids {
            let Some(song) = self.manifest.songs.get(&id) else {
                continue;
            };
            let (evidence, audio) = (song.evidence, song.audio);
            match evidence {
                EvidenceState::Missing => {
                    self.preview
                        .pending
                        .push(JoinPending::MissingLocalOriginal { local: id });
                }
                EvidenceState::Uncertain => {
                    self.preview
                        .pending
                        .push(JoinPending::UncertainLocalOriginal { local: id });
                }
                EvidenceState::Verified => {
                    let Some(audio) = audio else {
                        continue;
                    };
                    if self
                        .remote_groups
                        .contains_key(&(audio.digest, audio.byte_len))
                    {
                        self.mark_reuse(audio);
                    }
                }
            }
        }
    }

    fn preview_partial_empty(&mut self) -> Result<(), JoinError> {
        self.preview.awaiting_initial_completion = true;
        self.download_remote_only()?;
        Ok(())
    }

    fn preview_untrusted(&mut self) -> Result<(), JoinError> {
        let ids: Vec<Uuid> = self.manifest.songs.keys().copied().collect();
        for id in ids {
            let Some(song) = self.manifest.songs.get(&id) else {
                continue;
            };
            let (evidence, audio) = (song.evidence, song.audio);
            match evidence {
                EvidenceState::Missing => {
                    self.preview
                        .pending
                        .push(JoinPending::MissingLocalOriginal { local: id });
                    continue;
                }
                EvidenceState::Uncertain => {
                    self.preview
                        .pending
                        .push(JoinPending::UncertainLocalOriginal { local: id });
                    continue;
                }
                EvidenceState::Verified => (),
            }
            let Some(audio) = audio else {
                continue;
            };
            if self.remote.tombstones.contains(&id) {
                self.add_conflict(JoinConflict::TerminatedIdentity {
                    local: Some(id),
                    shared: id,
                });
                continue;
            }
            let candidates = self
                .remote_groups
                .get(&(audio.digest, audio.byte_len))
                .cloned()
                .unwrap_or_default();
            match candidates.as_slice() {
                [] => self
                    .preview
                    .pending
                    .push(JoinPending::UntrustedLocalOnly { local: id }),
                [shared, ..] => self.preview.pending.push(JoinPending::UntrustedMatch {
                    local: id,
                    shared: *shared,
                }),
            }
            for shared in candidates {
                self.handled_remote.insert(shared);
            }
            self.handled_local.insert(id);
        }
        let remote_ids: Vec<Uuid> = self.remote.songs.keys().copied().collect();
        for shared in remote_ids {
            if self.handled_remote.contains(&shared) {
                continue;
            }
            let Some(song) = self.remote.songs.get(&shared).cloned() else {
                continue;
            };
            let desired = media_path_for_remote(&song.path)?;
            if let Some(&local) = self.local_paths.get(&path_identity(desired.as_str())?) {
                self.add_conflict(JoinConflict::PathCollision {
                    path: desired.as_str().to_owned(),
                    local: Some(local),
                    remote: shared,
                });
            }
            self.preview
                .pending
                .push(JoinPending::UntrustedRemoteOnly { shared });
        }
        Ok(())
    }

    fn preview_trusted(&mut self) -> Result<(), JoinError> {
        self.check_digest_lengths();
        self.apply_existing_mappings();
        let local_ids: Vec<Uuid> = self.manifest.songs.keys().copied().collect();
        for id in local_ids {
            if self.handled_local.contains(&id) {
                continue;
            }
            let Some(song) = self.manifest.songs.get(&id).cloned() else {
                continue;
            };
            if self.remote.tombstones.contains(&id) {
                self.add_conflict(JoinConflict::TerminatedIdentity {
                    local: Some(id),
                    shared: id,
                });
                self.handled_local.insert(id);
                continue;
            }
            match song.evidence {
                EvidenceState::Missing => {
                    self.preview
                        .pending
                        .push(JoinPending::MissingLocalOriginal { local: id });
                    self.handled_local.insert(id);
                    continue;
                }
                EvidenceState::Uncertain => {
                    self.preview
                        .pending
                        .push(JoinPending::UncertainLocalOriginal { local: id });
                    self.handled_local.insert(id);
                    continue;
                }
                EvidenceState::Verified => (),
            }
            let Some(audio) = song.audio else {
                self.handled_local.insert(id);
                continue;
            };
            if self.bad_digests.contains(&audio.digest) {
                self.handled_local.insert(id);
                if let Some(remote_group) = self
                    .remote_groups
                    .get(&(audio.digest, audio.byte_len))
                    .cloned()
                {
                    self.handled_remote.extend(remote_group);
                }
                continue;
            }
            if let Some(remote_audio) = self.remote.songs.get(&id).map(|remote| remote.audio) {
                if remote_audio != audio {
                    self.add_conflict(JoinConflict::UuidCollision {
                        id,
                        local_digest: audio.digest,
                        remote_digest: remote_audio.digest,
                    });
                    self.handled_local.insert(id);
                    self.handled_remote.insert(id);
                    continue;
                }
            }
            let local_group = self
                .local_groups
                .get(&(audio.digest, audio.byte_len))
                .cloned()
                .unwrap_or_default();
            let remote_group = self
                .remote_groups
                .get(&(audio.digest, audio.byte_len))
                .cloned()
                .unwrap_or_default();
            if remote_group.is_empty() {
                self.plan_upload(id, &song, audio)?;
            } else if remote_group.len() == 1 && local_group.len() == 1 {
                let shared = remote_group[0];
                self.plan_link(id, shared, audio);
            } else {
                self.add_conflict(JoinConflict::AmbiguousAudio {
                    digest: audio.digest,
                    local: local_group,
                    remote: remote_group.clone(),
                });
                self.handled_local.insert(id);
                for shared in remote_group {
                    self.handled_remote.insert(shared);
                }
            }
        }
        self.download_remote_only()?;
        Ok(())
    }

    fn check_digest_lengths(&mut self) {
        let mut seen = BTreeSet::new();
        let audios: Vec<Audio> = self
            .manifest
            .songs
            .values()
            .filter_map(|song| song.audio)
            .collect();
        for audio in audios {
            if !seen.insert((audio.digest, audio.byte_len)) {
                continue;
            }
            if let Some(resource) = self.remote.resources.get(&audio.digest) {
                if resource.kind != ResourceKind::Audio || resource.byte_len != audio.byte_len {
                    self.bad_digests.insert(audio.digest);
                    self.add_conflict(JoinConflict::DigestLengthMismatch {
                        digest: audio.digest,
                        local: audio.byte_len,
                        remote: resource.byte_len,
                    });
                }
            }
        }
    }

    fn apply_existing_mappings(&mut self) {
        let Some(map) = self.map.clone() else {
            return;
        };
        let ids: Vec<Uuid> = self.manifest.songs.keys().copied().collect();
        for id in ids {
            let Some(mapping) = map.by_local(id).copied() else {
                continue;
            };
            match mapping.status {
                Status::Retired => {
                    self.add_conflict(JoinConflict::MappingConflict {
                        local: id,
                        shared: mapping.shared,
                        reason: "mapping is retired".into(),
                    });
                    self.handled_local.insert(id);
                }
                Status::Proposed => {
                    self.add_conflict(JoinConflict::MappingConflict {
                        local: id,
                        shared: mapping.shared,
                        reason: "mapping is only proposed".into(),
                    });
                    self.handled_local.insert(id);
                }
                Status::Confirmed => {
                    self.handled_local.insert(id);
                    if self.remote.tombstones.contains(&mapping.shared) {
                        self.add_conflict(JoinConflict::TerminatedIdentity {
                            local: Some(id),
                            shared: mapping.shared,
                        });
                        continue;
                    }
                    let Some(remote) = self.remote.songs.get(&mapping.shared) else {
                        self.add_conflict(JoinConflict::MappingConflict {
                            local: id,
                            shared: mapping.shared,
                            reason: "mapped shared song is absent".into(),
                        });
                        continue;
                    };
                    let remote_audio = remote.audio;
                    self.handled_remote.insert(mapping.shared);
                    match self.manifest.songs.get(&id).map(|song| song.evidence) {
                        Some(EvidenceState::Missing) => {
                            self.preview
                                .pending
                                .push(JoinPending::MissingLocalOriginal { local: id });
                            continue;
                        }
                        Some(EvidenceState::Uncertain) => {
                            self.preview
                                .pending
                                .push(JoinPending::UncertainLocalOriginal { local: id });
                            continue;
                        }
                        _ => (),
                    }
                    let local_audio = self.manifest.verified_audio(id);
                    if local_audio == Some(mapping.audio) && remote_audio == mapping.audio {
                        self.mark_reuse(mapping.audio);
                    } else {
                        self.add_conflict(JoinConflict::MappingConflict {
                            local: id,
                            shared: mapping.shared,
                            reason: "mapped audio version changed".into(),
                        });
                    }
                }
            }
        }
    }

    fn plan_upload(
        &mut self,
        local: Uuid,
        song: &super::manifest::LocalSong,
        audio: Audio,
    ) -> Result<(), JoinError> {
        if self
            .map
            .as_ref()
            .is_some_and(|map| map.by_shared(local).is_some())
        {
            self.add_conflict(JoinConflict::MappingConflict {
                local,
                shared: local,
                reason: "shared UUID is already mapped".into(),
            });
            self.handled_local.insert(local);
            return Ok(());
        }
        let shared = local;
        let path = shared_path_for_local(&song.record.media_path)?;
        self.preview.uploads.push(UploadItem {
            local,
            shared,
            audio,
            path,
            media_path: song.record.media_path.clone(),
            added_at: song.record.added_at,
            title: song.record.title.clone(),
            artist: song.record.artist.clone(),
            album: song.record.album.clone(),
        });
        self.preview.upload.items += 1;
        self.upload_digests.insert(audio.digest, audio.byte_len);
        self.handled_local.insert(local);
        Ok(())
    }

    fn plan_link(&mut self, local: Uuid, shared: Uuid, audio: Audio) {
        if self.remote.tombstones.contains(&shared)
            || self
                .map
                .as_ref()
                .is_some_and(|map| map.by_shared(shared).is_some())
            || (shared != local && self.manifest.songs.contains_key(&shared))
            || (shared != local && self.manifest.deleted_songs.contains(&shared))
        {
            self.add_conflict(JoinConflict::AmbiguousAudio {
                digest: audio.digest,
                local: vec![local],
                remote: vec![shared],
            });
            self.handled_local.insert(local);
            self.handled_remote.insert(shared);
            return;
        }
        self.preview.links.push(LinkItem {
            local,
            shared,
            audio,
        });
        self.mark_reuse(audio);
        self.handled_local.insert(local);
        self.handled_remote.insert(shared);
    }

    fn download_remote_only(&mut self) -> Result<(), JoinError> {
        let remote_ids: Vec<Uuid> = self.remote.songs.keys().copied().collect();
        for shared in remote_ids {
            if self.handled_remote.contains(&shared) {
                continue;
            }
            let Some(remote_song) = self.remote.songs.get(&shared).cloned() else {
                continue;
            };
            if self.manifest.deleted_songs.contains(&shared) {
                self.add_conflict(JoinConflict::TerminatedIdentity {
                    local: None,
                    shared,
                });
                self.handled_remote.insert(shared);
                continue;
            }
            if self.bad_digests.contains(&remote_song.audio.digest) {
                self.handled_remote.insert(shared);
                continue;
            }
            if let Some(local_song) = self.manifest.songs.get(&shared) {
                if local_song.digest == remote_song.audio.digest {
                    self.preview
                        .pending
                        .push(JoinPending::MissingLocalOriginal { local: shared });
                } else {
                    self.add_conflict(JoinConflict::UuidCollision {
                        id: shared,
                        local_digest: local_song.digest,
                        remote_digest: remote_song.audio.digest,
                    });
                }
                self.handled_remote.insert(shared);
                continue;
            }
            let key = (remote_song.audio.digest, remote_song.audio.byte_len);
            if let Some(local_group) = self.local_groups.get(&key) {
                if !local_group.is_empty() {
                    let remote_group = self.remote_groups.get(&key).cloned().unwrap_or_default();
                    self.add_conflict(JoinConflict::AmbiguousAudio {
                        digest: remote_song.audio.digest,
                        local: local_group.clone(),
                        remote: remote_group,
                    });
                    self.handled_remote.insert(shared);
                    continue;
                }
            }
            let local = free_local_id(shared, &self.occupied_ids);
            self.occupied_ids.insert(local);
            let desired = media_path_for_remote(&remote_song.path)?;
            let desired_key = path_identity(desired.as_str())?;
            if let Some(existing) = self.local_paths.get(&desired_key) {
                self.add_conflict(JoinConflict::PathCollision {
                    path: desired.as_str().to_owned(),
                    local: Some(*existing),
                    remote: shared,
                });
            }
            let (local_path, renamed) = safe_local_path(&desired, &mut self.occupied_paths)?;
            if renamed && !self.local_paths.contains_key(&desired_key) {
                self.add_conflict(JoinConflict::PathCollision {
                    path: desired.as_str().to_owned(),
                    local: None,
                    remote: shared,
                });
            }
            self.preview.downloads.push(DownloadItem {
                shared,
                local,
                audio: remote_song.audio,
                remote_path: remote_song.path.clone(),
                local_path,
                renamed,
            });
            self.preview.download.items += 1;
            self.download_digests
                .insert(remote_song.audio.digest, remote_song.audio.byte_len);
            self.handled_remote.insert(shared);
        }
        Ok(())
    }

    fn finish(
        mut self,
        replay: &LibraryReplay,
        evidence: &Evidence,
        options: &JoinOptions,
    ) -> JoinPreview {
        self.preview.reuse.bytes = self.reuse_digests.values().sum();
        self.preview.upload.bytes = self.upload_digests.values().sum();
        self.preview.download.bytes = self.download_digests.values().sum();
        self.preview.required_bytes = self.preview.download.bytes;
        self.preview.available_bytes = options.available_bytes;
        self.preview.fits = options
            .available_bytes
            .is_none_or(|available| available >= self.preview.required_bytes);
        self.preview.remote_version = self.remote.head.version;
        self.preview.remote_publish_id = self.remote.head.publish_id;
        self.preview.remote_generation = self.remote.head.generation;
        self.preview.initial_complete = self.remote.complete();
        self.preview.local_songs = self.manifest.songs.len();
        let plan = Digest::of(
            format!(
                "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
                self.preview.reuse,
                self.preview.upload,
                self.preview.download,
                self.preview.uploads,
                self.preview.downloads,
                self.preview.links,
                self.preview.conflicts,
                self.preview.pending
            )
            .as_bytes(),
        );
        self.preview.state = PreviewState {
            directory: replay.head().map(|(seq, digest)| (seq, digest.to_owned())),
            remote_token: self.remote.token.clone(),
            remote_version: self.remote.head.version,
            remote_publish_id: self.remote.head.publish_id,
            remote_generation: self.remote.head.generation,
            evidence: evidence_fingerprint(evidence),
            available: options.available_bytes,
            required: self.preview.required_bytes,
            provenance: options.provenance,
            plan,
        };
        self.preview
    }
}
