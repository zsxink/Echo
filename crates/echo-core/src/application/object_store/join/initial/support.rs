//! Writer bootstrap and bound/unbound opening helpers for initial publication.

use super::super::manifest::{active_scope, LocalManifest};
use super::super::remote::RemoteManifest;
use super::{Initial, JoinError, Opened, Unbound};
use crate::application::object_store::identity::Evidence;
use crate::application::object_store::recovery::Journal;
use crate::application::object_store::Catalog;
use crate::application::ports::object_store::{Condition, StoreError};
use crate::domain::object_store::journal::{Recovery, Scope};
use crate::domain::object_store::{Head, Mode};
use uuid::Uuid;

impl Initial<'_> {
    pub(super) fn bootstrap_if_empty(&self) -> Result<(), JoinError> {
        let existing = match self.store.head(None) {
            Ok(snapshot) => snapshot,
            Err(StoreError::Missing) => None,
            Err(error) => return Err(error.into()),
        };
        if existing.is_some() {
            return Ok(());
        }
        // Never replace a lost remote root while a local binding still points
        // at it; that would strand local recovery and shared identity state.
        let replay = self
            .control
            .durability()
            .ok_or_else(|| JoinError::Invalid("library durability is unavailable".into()))?
            .recover(self.root)?;
        if active_scope(&replay)?.is_some() {
            return Err(JoinError::NotInitialOwner);
        }
        let candidate = Head::initial(Uuid::new_v4(), self.writer_id);
        match self.store.publish(Condition::Create, &candidate) {
            Ok(_) => Ok(()),
            // A concurrent creator won the create condition; `open_unbound`
            // validates whether this device owns the resulting root.
            Err(StoreError::Changed | StoreError::Unknown) => match self.store.head(None) {
                Ok(Some(_)) => Ok(()),
                Ok(None) | Err(StoreError::Missing) => Err(StoreError::Unknown.into()),
                Err(error) => Err(error.into()),
            },
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn open_unbound(&self, evidence: &Evidence) -> Result<Unbound<'_>, JoinError> {
        let replay = self
            .control
            .durability()
            .ok_or_else(|| JoinError::Invalid("library durability is unavailable".into()))?
            .recover(self.root)?;
        let catalog = Catalog::load(self.store)?;
        let remote = RemoteManifest::read(&catalog)?;
        if remote.head.mode != Mode::Initializing || remote.complete() {
            return Err(JoinError::NotInitialOwner);
        }
        if remote.head.initial_publish.writer_id != self.writer_id {
            return Err(JoinError::NotInitialOwner);
        }
        let manifest = LocalManifest::read(&replay, evidence)?;
        let active = active_scope(&replay)?;
        if let Some(scope) = active {
            if scope.shared != remote.head.library_id
                || scope.generation != remote.head.generation
                || scope.writer != self.writer_id
            {
                return Err(JoinError::NotInitialOwner);
            }
            let journal = self.journal(scope);
            let recovery = Recovery::read(scope, replay.states())?
                .ok_or_else(|| JoinError::Invalid("bound recovery is missing".into()))?;
            journal.authorize(&recovery)?;
            return Ok((journal, scope, recovery, replay, catalog, remote, manifest));
        }
        let local = self
            .control
            .read_manifest(self.root)?
            .map(|manifest| manifest.library_id)
            .ok_or_else(|| JoinError::Invalid("local library manifest is missing".into()))?;
        if !self.installation.matches(self.root, local) {
            return Err(JoinError::Invalid("installation identity mismatch".into()));
        }
        let writer = self.installation.start(self.writer_id, &remote.head)?;
        let scope = Scope::new(local, &writer);
        let recovery = Recovery::new(local, writer);
        let journal = self.journal(scope);
        Ok((journal, scope, recovery, replay, catalog, remote, manifest))
    }

    pub(super) fn open(&self, evidence: &Evidence) -> Result<Opened<'_>, JoinError> {
        let replay = self
            .control
            .durability()
            .ok_or_else(|| JoinError::Invalid("library durability is unavailable".into()))?
            .recover(self.root)?;
        let catalog = Catalog::load(self.store)?;
        let remote = RemoteManifest::read(&catalog)?;
        let scope = active_scope(&replay)?
            .ok_or_else(|| JoinError::Invalid("initial publication has not been started".into()))?;
        if remote.head.mode == Mode::Maintenance
            || remote.head.initial_publish.writer_id != self.writer_id
            || scope.writer != self.writer_id
            || scope.shared != remote.head.library_id
            || scope.generation != remote.head.generation
        {
            return Err(JoinError::NotInitialOwner);
        }
        let journal = self.journal(scope);
        let recovery = Recovery::read(scope, replay.states())?
            .ok_or_else(|| JoinError::Invalid("bound recovery is missing".into()))?;
        journal.authorize(&recovery)?;
        let manifest = LocalManifest::read(&replay, evidence)?;
        Ok(Opened {
            journal,
            scope,
            recovery,
            replay,
            catalog,
            remote,
            manifest,
        })
    }

    pub(super) fn local_asset(&self, hash: &str) -> Result<Option<Vec<u8>>, JoinError> {
        let durable = self
            .control
            .durability()
            .ok_or_else(|| JoinError::Invalid("library durability is unavailable".into()))?;
        durable.read_asset(self.root, hash).map_err(JoinError::Core)
    }

    fn journal(&self, scope: Scope) -> Journal<'_> {
        Journal {
            control: self.control,
            projection: self.projection,
            root: self.root,
            scope,
            installation: self.installation,
        }
    }
}
