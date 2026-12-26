//! Exclusive first publication. Only the writer registered in the initializing
//! root may publish batches, update the confirmed scope or write completion.
//! Other devices can read published entries through `Catalog`/join preview.
//!
//! This module owns the shared public types and lifecycle; batching, scope
//! reconciliation, record planning and binding/opening live in submodules.

use super::manifest::LocalManifest;
use super::remote::RemoteManifest;
use super::{JoinError, StaleReason};
use crate::application::object_store::identity::Evidence;
use crate::application::object_store::recovery::Journal;
use crate::application::object_store::Catalog;
use crate::application::ports::object_store::{
    Condition, ContentStore, LocalOriginalSource, StoreError, VersionStore,
};
use crate::application::ports::{ControlPlanePort, LibraryProjectionPort};
use crate::domain::library::durability::{ChangeOrigin, LibraryBatch, LibraryReplay};
use crate::domain::object_store::identity::Audio;
use crate::domain::object_store::journal::{InitialItem, InitialScope, LocalKey, Recovery, Scope};
use crate::domain::object_store::writer::Installation;
use crate::domain::object_store::{Digest, Mode, Receipt};
use crate::LibraryRootId;
use std::sync::Arc;
use uuid::Uuid;

mod batch;
mod records;
mod scope;
mod support;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InitialDependency {
    pub key: LocalKey,
    pub song: Uuid,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ScopeChange {
    Replaced {
        local: Uuid,
        old: Audio,
        new: Audio,
        published: bool,
    },
    Deleted {
        local: Uuid,
        audio: Audio,
        published: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScopeState {
    directory: Option<(u64, String)>,
    remote_token: String,
    remote_version: u64,
    scope_version: u64,
    evidence: Digest,
    plan: Digest,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScopePreview {
    pub scope_version: u64,
    pub changes: Vec<ScopeChange>,
    pub dependents: Vec<InitialDependency>,
    pub deferred_new: usize,
    pub unreadable: Vec<Uuid>,
    pub(crate) state: ScopeState,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InitialStatus {
    pub scope_version: u64,
    pub covered_through: u64,
    pub published_songs: usize,
    pub pending_songs: usize,
    pub paused_songs: usize,
    pub deferred_new: usize,
    pub pending_dependents: usize,
    pub complete: bool,
    pub remote_version: u64,
    pub mode: Mode,
    pub confirmed_batches: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InitialBatchOutcome {
    pub published: bool,
    pub songs: usize,
    pub records: usize,
    pub receipt: Option<Receipt>,
    pub paused: Vec<Uuid>,
    pub status: InitialStatus,
}

pub struct Initial<'a> {
    pub control: &'a dyn ControlPlanePort,
    pub projection: &'a dyn LibraryProjectionPort,
    pub store: &'a dyn VersionStore,
    pub content: &'a dyn ContentStore,
    pub originals: &'a dyn LocalOriginalSource,
    pub root: LibraryRootId,
    pub installation: Installation,
    pub writer_id: Uuid,
    pub batch_size: usize,
}

struct Opened<'a> {
    journal: Journal<'a>,
    scope: Scope,
    recovery: Recovery,
    /// The whole-library replay. It is shared with the durability control
    /// plane, so holding it here never copies the library.
    replay: Arc<LibraryReplay>,
    catalog: Catalog,
    remote: RemoteManifest,
    manifest: LocalManifest,
}

type Unbound<'a> = (
    Journal<'a>,
    Scope,
    Recovery,
    Arc<LibraryReplay>,
    Catalog,
    RemoteManifest,
    LocalManifest,
);

struct ScopeView {
    status: InitialStatus,
    ready: Vec<Uuid>,
    paused: Vec<Uuid>,
    unreadable: Vec<Uuid>,
    deferred_new: usize,
    changes: Vec<ScopeChange>,
    dependents: Vec<InitialDependency>,
}

impl Initial<'_> {
    /// Establish the exclusive local writer and persist the initial scope.
    ///
    /// # Errors
    /// Refuses another writer, an unbound root with prior receipts, or invalid
    /// directory evidence.
    pub fn start(&self, evidence: &Evidence) -> Result<InitialStatus, JoinError> {
        self.bootstrap_if_empty()?;
        let (journal, scope, recovery, replay, catalog, _remote, manifest) =
            self.open_unbound(evidence)?;
        if recovery.initial.is_none() {
            let head = catalog.snapshot().head.clone();
            if head.initial_publish.confirmed_batches != 0 || !head.receipts.is_empty() {
                return Err(JoinError::NotInitialOwner);
            }
            let seq = replay.head().map_or(0, |(seq, _)| seq);
            let items = manifest
                .songs
                .iter()
                .map(|(&id, song)| {
                    let byte_len = song
                        .audio
                        .filter(|audio| audio.digest == song.digest)
                        .map(|audio| audio.byte_len);
                    (
                        id,
                        InitialItem {
                            digest: song.digest,
                            byte_len,
                        },
                    )
                })
                .collect();
            let mut next = recovery;
            next.initial = Some(InitialScope::new(
                head.initial_publish.scope_version,
                seq,
                seq,
                items,
            ));
            let batch =
                LibraryBatch::new(Uuid::new_v4(), scope.local, ChangeOrigin::Recovery, vec![]);
            let persisted = Recovery::read(scope, replay.states())?;
            journal.commit(persisted.as_ref(), &next, batch)?;
        }
        self.status(evidence)
    }

    /// Read-only status for the exclusive publisher.
    ///
    /// # Errors
    /// Refuses another writer, a changed binding or damaged evidence.
    pub fn status(&self, evidence: &Evidence) -> Result<InitialStatus, JoinError> {
        let opened = self.open(evidence)?;
        let view = Self::scope_view(&opened, evidence)?;
        Ok(view.status)
    }

    /// Mark first publication complete only when every confirmed item,
    /// reference and dependency is delivered and no gap remains.
    ///
    /// # Errors
    /// Refuses another writer, stale root, unconfirmed frozen batch or gaps.
    pub fn finish(&self, evidence: &Evidence) -> Result<InitialStatus, JoinError> {
        let mut opened = self.open(evidence)?;
        if opened.remote.complete() {
            return self.status(evidence);
        }
        if opened.recovery.writer.frozen().is_some() {
            return Err(JoinError::UnconfirmedBatch);
        }
        let view = Self::scope_view(&opened, evidence)?;
        if !view.changes.is_empty()
            || !view.unreadable.is_empty()
            || !view.ready.is_empty()
            || view.status.pending_songs > 0
            || view.status.paused_songs > 0
            || view.status.pending_dependents > 0
            || !Self::dependencies_complete(&opened)?
        {
            return Ok(view.status);
        }
        let head = opened.catalog.snapshot().head.clone();
        let mut next_head = head.next()?;
        next_head.mode = Mode::Normal;
        next_head.initial_publish.complete = true;
        head.validate_successor(&next_head)?;
        match self
            .store
            .publish(Condition::Match(&opened.remote.token), &next_head)
        {
            Ok(_) => (),
            Err(StoreError::Unknown) => {
                let latest = self.store.head(None)?;
                if latest.is_none_or(|snapshot| {
                    snapshot.head.version != next_head.version
                        || !snapshot.head.initial_publish.complete
                }) {
                    return Err(StoreError::Unknown.into());
                }
            }
            Err(StoreError::Changed) => return Err(JoinError::Stale(StaleReason::Remote)),
            Err(error) => return Err(error.into()),
        }
        opened.catalog.refresh(self.store)?;
        opened.remote = RemoteManifest::read(&opened.catalog)?;
        self.status(evidence)
    }
}
