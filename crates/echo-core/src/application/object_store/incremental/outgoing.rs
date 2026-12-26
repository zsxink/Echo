//! Prepare local edits against the last *applied* shared value, not a newer
//! value fetched while the edit was still waiting in the local directory.
use super::{batch, observe, ready, save_at, work, Error, Incremental, OriginalStatus, Result};
use crate::application::object_store::publication::{Goal, Progress, Publisher};
use crate::application::object_store::recovery::Journal;
use crate::application::object_store::{Catalog, ObjectKey};
use crate::application::ports::object_store::{StoreError, StoreResult};
use crate::domain::library::PortableRecord;
use crate::domain::object_store::identity::Direction;
use crate::domain::object_store::journal::{LocalKey, Recovery};
use crate::domain::object_store::writer::{Intent, WriterState};
use crate::domain::object_store::{ProtocolError, Record, Resource};
use crate::error::Error as LocalError;
use std::time::Duration;
use uuid::Uuid;

impl Incremental {
    /// Return the last applied shared value even if the observed head contains
    /// a newer, not-yet-received version of the same key.
    #[must_use]
    pub fn confirmed(&self, key: ObjectKey) -> Option<&Record> {
        self.groups
            .iter()
            .find_map(|(_, w)| w.keys.contains(&key).then(|| w.prior.get(&key)))
            .unwrap_or_else(|| self.catalog.get(key))
    }

    /// Resolve a candidate from its actual immutable operation and translate
    /// its song references through the current confirmed local mapping.
    ///
    /// # Errors
    /// Fails closed on a missing identity, stale operation or changed directory.
    pub fn admit(
        &mut self,
        journal: &Journal<'_>,
        key: LocalKey,
        convert: impl FnOnce(
            &PortableRecord,
            Option<&PortableRecord>,
        ) -> std::result::Result<Record, LocalError>,
    ) -> Result<()> {
        self.verify(journal)?;
        let source = *self.state.candidates.get(&key).ok_or(Error::Pending)?;
        let portable = journal.candidate(key, source)?;
        if portable.is_tombstone() {
            return Err(Error::Pending);
        }
        let converted = convert(&portable, self.state.baselines.get(&key))?;
        if matches!(converted, Record::Tombstone { .. }) {
            return Err(Error::Pending);
        }
        let mut next = self.state.clone();
        self.convert_edit(&mut next, key, source, &converted)?;
        self.save(journal, next, batch(&self.state))
    }

    pub(super) fn convert_edit(
        &self,
        next: &mut Recovery,
        key: LocalKey,
        source: Uuid,
        converted: &Record,
    ) -> Result<()> {
        if work::local_key(converted) != Some(key) {
            return Err(ProtocolError::Identity.into());
        }
        let local = self.identities.translate(Direction::Outbound, converted)?;
        let shared = ObjectKey::of(&local);
        let base = self.confirmed(shared).cloned();
        let operation_id = ready::operation_id(source, key)?;
        next.admit(
            key,
            source,
            Intent {
                operation_id,
                base,
                local,
            },
        )?;
        Ok(())
    }

    /// Stage only the selected ready intents. The durable local freeze and the
    /// CAS are separate. A lost response leaves the exact same batch resumable.
    ///
    /// # Errors
    /// Failed or ambiguous publication requires reopening the durable prefix.
    pub fn publish(
        self,
        journal: &Journal<'_>,
        publisher: &Publisher<'_>,
        ids: &[Uuid],
    ) -> Result<Self> {
        self.publish_selection(journal, publisher, Some(ids), |_| {
            Ok(OriginalStatus::Offline)
        })
        .map(|(pass, _)| pass)
    }

    /// Publish all independent ready operations, leaving blocked work in the
    /// directory without consuming a batch number. The transfer layer's
    /// verifier runs outside the write lock, again after staging the pages.
    ///
    /// # Errors
    /// A changed proof, stale directory, failed page or uncertain PUT stops
    /// the pass. Reopen to reconcile any already frozen batch.
    pub fn publish_ready(
        self,
        journal: &Journal<'_>,
        publisher: &Publisher<'_>,
        verify: impl FnMut(&Resource) -> StoreResult<OriginalStatus>,
    ) -> Result<Self> {
        self.publish_selection(journal, publisher, None, verify)
            .map(|(pass, _)| pass)
    }

    pub(super) fn publish_ready_counted(
        self,
        journal: &Journal<'_>,
        publisher: &Publisher<'_>,
        verify: impl FnMut(&Resource) -> StoreResult<OriginalStatus>,
    ) -> Result<(Self, bool)> {
        self.publish_selection(journal, publisher, None, verify)
    }

    /// Freeze only the ready operations, leaving the exact conditional request
    /// durable without sending it. Used by callers that must recheck identity
    /// again before a later root attempt.
    pub(super) fn freeze_ready(
        mut self,
        journal: &Journal<'_>,
        publisher: &Publisher<'_>,
        mut verify: impl FnMut(&Resource) -> StoreResult<OriginalStatus>,
    ) -> Result<(Self, bool)> {
        self.verify(journal)?;
        publisher.owner(&self.state.writer)?;
        let (ids, originals) = self.ready(None, &mut verify)?;
        if ids.is_empty() {
            return Ok((self, false));
        }
        let mut writer = self.state.writer.clone();
        let _prepared = publisher.freeze_checked(
            &self.catalog,
            &mut writer,
            &ids,
            || {
                for resource in &originals {
                    if verify(resource)? != OriginalStatus::Verified {
                        return Err(StoreError::Changed);
                    }
                }
                Ok(())
            },
            |w| save_writer(journal, &mut self.directory, &mut self.state, w),
        )?;
        Ok((self, true))
    }

    fn publish_selection(
        mut self,
        journal: &Journal<'_>,
        publisher: &Publisher<'_>,
        requested: Option<&[Uuid]>,
        mut verify: impl FnMut(&Resource) -> StoreResult<OriginalStatus>,
    ) -> Result<(Self, bool)> {
        self.verify(journal)?;
        publisher.owner(&self.state.writer)?;
        let (ids, originals) = self.ready(requested, &mut verify)?;
        if requested.is_some_and(|expected| expected.is_empty() || expected.len() != ids.len()) {
            return Err(Error::Pending);
        }
        if ids.is_empty() {
            return Ok((self, false));
        }
        let mut writer = self.state.writer.clone();
        let prepared = publisher.freeze_checked(
            &self.catalog,
            &mut writer,
            &ids,
            || {
                for resource in &originals {
                    if verify(resource)? != OriginalStatus::Verified {
                        return Err(StoreError::Changed);
                    }
                }
                Ok(())
            },
            |w| save_writer(journal, &mut self.directory, &mut self.state, w),
        )?;
        let groups = work::align(&self.catalog, &prepared.delta);
        prepared.publish(&mut self.catalog, publisher.store)?;
        let mut next = self.state.clone();
        next.writer = writer.confirmed(&self.catalog.snapshot().head)?;
        let mut receipt = batch(&next);
        observe(&mut next, self.catalog.snapshot(), &mut receipt)?;
        for (kind, work) in groups {
            work.append(kind, &self.catalog, &mut next, &mut receipt)?;
        }
        self.save(journal, next, receipt)?;
        Ok((self, true))
    }

    /// Reconcile or finish the exact frozen request before accepting new work.
    ///
    /// # Errors
    /// Any transfer or checkpoint error leaves the last directory proof intact.
    pub fn resume(
        mut self,
        journal: &Journal<'_>,
        publisher: &Publisher<'_>,
        goal: Goal,
        wait: impl FnMut(Duration) -> StoreResult<()>,
    ) -> Result<(Self, Progress)> {
        self.verify(journal)?;
        if self.state.writer.frozen().is_none() {
            return Err(Error::Pending);
        }
        let mut writer = self.state.writer.clone();
        let progress = publisher.resume(
            &mut self.catalog,
            &mut writer,
            goal,
            |w| {
                if w.frozen().is_some() {
                    save_writer(journal, &mut self.directory, &mut self.state, w)?;
                }
                // Leave the proof intact until open can commit the terminal
                // receipt and covered ranges in the same directory operation.
                Ok(())
            },
            wait,
        )?;
        Ok((Self::open(journal, publisher.store)?, progress))
    }

    pub(super) fn resume_guarded(
        mut self,
        journal: &Journal<'_>,
        publisher: &Publisher<'_>,
        goal: Goal,
        allow_apply: impl FnMut(&Catalog) -> bool,
        wait: impl FnMut(Duration) -> StoreResult<()>,
    ) -> Result<(Self, Progress)> {
        self.verify(journal)?;
        if self.state.writer.frozen().is_none() {
            return Err(Error::Pending);
        }
        let mut writer = self.state.writer.clone();
        let progress = publisher.resume_guarded(
            &mut self.catalog,
            &mut writer,
            goal,
            allow_apply,
            |w| {
                if w.frozen().is_some() {
                    save_writer(journal, &mut self.directory, &mut self.state, w)?;
                }
                Ok(())
            },
            wait,
        )?;
        Ok((Self::open(journal, publisher.store)?, progress))
    }
}

pub(super) fn save_writer(
    journal: &Journal<'_>,
    directory: &mut (u64, String),
    state: &mut Recovery,
    writer: &WriterState,
) -> std::result::Result<(), LocalError> {
    let mut next = state.clone();
    next.writer = writer.clone();
    save_at(journal, directory, state, next, batch(state))
}
