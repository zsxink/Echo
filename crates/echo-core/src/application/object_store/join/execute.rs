//! Confirmed join execution: recompute the read-only preview under the same
//! root condition, bind the local writer, publish verified uploads, restore
//! missing remote songs through the receiver and commit identity mappings only
//! after successful transfers. No preview decision writes local state.
mod download;
mod upload;

use super::compare::{self, Amount, JoinOptions, JoinPending, JoinPreview, UploadItem};
use super::manifest::{active_scope, LocalManifest};
use super::remote::RemoteManifest;
use super::{JoinError, StaleReason};
use crate::application::object_store::identity::Evidence;
use crate::application::object_store::publication::PublishError;
use crate::application::object_store::recovery::Journal;
use crate::application::object_store::Catalog;
use crate::application::ports::object_store::{
    download::DownloadFiles, ContentStore, LocalOriginalSource, StoreError, VersionStore,
};
use crate::application::ports::{
    ControlPlanePort, LibraryDurabilityPort, LibraryProjectionPort, LibraryRepository,
};
use crate::domain::library::durability::{ChangeOrigin, LibraryBatch};
use crate::domain::library::DeviceId;
use crate::domain::object_store::identity::Audio;
use crate::domain::object_store::journal::{Recovery, Scope};
use crate::domain::object_store::writer::Installation;
use crate::domain::object_store::Head;
use crate::LibraryRootId;
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MissingOriginal {
    pub local: Option<Uuid>,
    pub shared: Option<Uuid>,
    pub audio: Option<Audio>,
    pub path: Option<String>,
    /// Failure context for a missing or corrupt referenced remote original.
    pub failure: Option<crate::domain::object_store::repair::RepairFailure>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JoinOutcome {
    pub reused: Amount,
    pub uploaded: Amount,
    pub downloaded: Amount,
    pub links: usize,
    pub mapped: usize,
    pub missing: Vec<MissingOriginal>,
    pub pending: Vec<JoinPending>,
    pub complete: bool,
    pub remote_version: u64,
}

pub struct Join<'a> {
    pub control: &'a dyn ControlPlanePort,
    pub projection: &'a dyn LibraryProjectionPort,
    pub libraries: &'a dyn LibraryRepository,
    pub files: &'a dyn DownloadFiles,
    pub version: &'a dyn VersionStore,
    pub content: &'a dyn ContentStore,
    pub originals: &'a dyn LocalOriginalSource,
    pub root: LibraryRootId,
    pub installation: Installation,
    pub writer_id: Uuid,
    /// Desktop-local device identity used for local record authorship and the
    /// SQLite playback bucket. It is independent of the shared writer UUID.
    pub device: DeviceId,
}

impl Join<'_> {
    /// Strictly read-only comparison. No mapping, media or local record is
    /// written, and a cancel after this call leaves both sides unchanged.
    ///
    /// # Errors
    /// Rejects unreadable local evidence, a different binding or a damaged root.
    pub fn preview(
        &self,
        evidence: &Evidence,
        options: &JoinOptions,
    ) -> Result<JoinPreview, JoinError> {
        compare::build(self.control, self.root, self.version, evidence, options)
    }

    /// Apply one confirmed preview. Any local, remote, evidence, capacity or
    /// plan change invalidates it; the caller must preview again.
    ///
    /// # Errors
    /// Stale previews, unresolved conflicts, insufficient space, missing
    /// originals, protocol conflicts and transfer failures fail closed.
    pub fn confirm(
        &self,
        preview: &JoinPreview,
        evidence: &Evidence,
        options: &JoinOptions,
    ) -> Result<JoinOutcome, JoinError> {
        let fresh = self.preview(evidence, options)?;
        if let Some(reason) = stale_reason(&fresh, preview) {
            return Err(JoinError::Stale(reason));
        }
        if fresh.requires_review() || fresh.has_blocking_conflict() {
            return Err(JoinError::ReviewRequired);
        }
        if fresh.awaiting_initial_completion {
            return Err(JoinError::InitialIncomplete);
        }
        if !fresh.fits {
            return Err(JoinError::InsufficientSpace {
                required: fresh.required_bytes,
                available: fresh.available_bytes.unwrap_or(0),
            });
        }
        self.preflight(&fresh.uploads)?;
        let durable = self.durable()?;
        let replay = durable.recover(self.root)?;
        let manifest = LocalManifest::read(&replay, evidence)?;
        let mut missing = Vec::new();
        for pending in &fresh.pending {
            match pending {
                JoinPending::MissingLocalOriginal { local }
                | JoinPending::UncertainLocalOriginal { local } => {
                    let song = manifest.songs.get(local);
                    missing.push(MissingOriginal {
                        local: Some(*local),
                        shared: None,
                        audio: song.and_then(|song| song.audio),
                        path: song.map(|song| song.record.media_path.as_str().to_owned()),
                        failure: None,
                    });
                }
                JoinPending::AwaitInitialCompletion
                | JoinPending::UntrustedLocalOnly { .. }
                | JoinPending::UntrustedRemoteOnly { .. }
                | JoinPending::UntrustedMatch { .. } => (),
            }
        }
        let remote = RemoteManifest::read(&Catalog::load(self.version)?)?;
        let scope = self.ensure_binding(&remote.head)?;
        if !fresh.uploads.is_empty() {
            self.publish_uploads(scope, &manifest, &fresh, &remote)?;
        }
        self.download_assets(scope, &mut missing)?;
        let downloaded = self.download_all(scope, &fresh.downloads, &mut missing)?;
        let final_catalog = Catalog::load(self.version)?;
        let final_head = final_catalog.snapshot().head.clone();
        let mapped = self.commit_mappings(scope, &fresh, &downloaded, &final_head)?;
        let mut downloaded_digests = BTreeMap::new();
        for item in &downloaded {
            downloaded_digests.insert(item.audio.digest, item.audio.byte_len);
        }
        let downloaded_amount = Amount {
            items: downloaded.len(),
            bytes: downloaded_digests.values().sum(),
        };
        let complete = missing.is_empty()
            && fresh.pending.is_empty()
            && !fresh.awaiting_initial_completion
            && !fresh.requires_review()
            && !fresh.has_blocking_conflict();
        Ok(JoinOutcome {
            reused: fresh.reuse,
            uploaded: fresh.upload,
            downloaded: downloaded_amount,
            links: fresh.links.len(),
            mapped,
            missing,
            pending: fresh.pending,
            complete,
            remote_version: final_head.version,
        })
    }

    pub(super) fn durable(&self) -> Result<&dyn LibraryDurabilityPort, JoinError> {
        self.control
            .durability()
            .ok_or_else(|| JoinError::Invalid("library durability is unavailable".into()))
    }

    pub(super) fn local_asset(&self, hash: &str) -> Result<Option<Vec<u8>>, JoinError> {
        let durable = self.durable()?;
        durable.read_asset(self.root, hash).map_err(JoinError::Core)
    }

    pub(super) fn journal(&self, scope: Scope) -> Journal<'_> {
        Journal {
            control: self.control,
            projection: self.projection,
            root: self.root,
            scope,
            installation: self.installation,
        }
    }

    fn ensure_binding(&self, head: &Head) -> Result<Scope, JoinError> {
        let durable = self.durable()?;
        let replay = durable.recover(self.root)?;
        if let Some(scope) = active_scope(&replay)? {
            if (scope.shared, scope.generation) != (head.library_id, head.generation) {
                return Err(JoinError::Invalid(
                    "local directory is bound to another shared library".into(),
                ));
            }
            let journal = self.journal(scope);
            let recovery = Recovery::read(scope, replay.states())?
                .ok_or_else(|| JoinError::Invalid("bound recovery is missing".into()))?;
            journal.authorize(&recovery)?;
            return Ok(scope);
        }
        if !head.initial_publish.complete {
            return Err(JoinError::InitialIncomplete);
        }
        let local = self
            .control
            .read_manifest(self.root)?
            .map(|manifest| manifest.library_id)
            .ok_or_else(|| JoinError::Invalid("local library manifest is missing".into()))?;
        if !self.installation.matches(self.root, local) {
            return Err(JoinError::Invalid("installation identity mismatch".into()));
        }
        let writer = self.installation.start(self.writer_id, head)?;
        let scope = Scope::new(local, &writer);
        let recovery = Recovery::new(local, writer);
        let journal = self.journal(scope);
        let batch = LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::Recovery, vec![]);
        journal.commit(None, &recovery, batch)?;
        Ok(scope)
    }

    fn preflight(&self, uploads: &[UploadItem]) -> Result<(), JoinError> {
        // Only confirm each source still exists. The actual upload reads and
        // verifies the bytes it sends, so a whole-file pre-read here would
        // duplicate work and could not replace that send-time check.
        for item in uploads {
            if self.originals.open(self.root, &item.media_path)?.is_none() {
                return Err(JoinError::SourceUnavailable(item.local));
            }
        }
        Ok(())
    }
}

pub(super) fn stale_reason(fresh: &JoinPreview, preview: &JoinPreview) -> Option<StaleReason> {
    let (a, b) = (&fresh.state, &preview.state);
    if a.directory != b.directory {
        Some(StaleReason::Local)
    } else if a.remote_token != b.remote_token {
        Some(StaleReason::Remote)
    } else if a.evidence != b.evidence {
        Some(StaleReason::Evidence)
    } else if a.available != b.available {
        Some(StaleReason::Capacity)
    } else if a.plan != b.plan
        || a.required != b.required
        || a.remote_version != b.remote_version
        || a.remote_publish_id != b.remote_publish_id
        || a.remote_generation != b.remote_generation
        || a.provenance != b.provenance
    {
        Some(StaleReason::Plan)
    } else {
        None
    }
}

pub(super) fn publish_error(error: PublishError) -> JoinError {
    match error {
        PublishError::Store(error) => JoinError::Store(error),
        PublishError::Protocol(error) => JoinError::Store(StoreError::Protocol(error)),
        PublishError::Persist(error) => JoinError::Core(error),
        PublishError::Conflict(_) => JoinError::ReviewRequired,
    }
}
