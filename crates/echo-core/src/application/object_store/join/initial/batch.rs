//! Batched publication of ready songs and reconciliation of frozen batches.

use super::super::remote::RemoteManifest;
use super::super::support::operation_id;
use super::{Initial, InitialBatchOutcome, JoinError, Opened};
use crate::application::object_store::identity::Evidence;
use crate::application::object_store::publication::{Goal, Progress, PublishError, Publisher};
use crate::application::ports::object_store::StoreError;
use crate::domain::object_store::writer::Intent;
use crate::domain::object_store::{ObjectKey, Receipt, Record};
use uuid::Uuid;

impl Initial<'_> {
    /// Publish the next ready batch under the current root condition. Already
    /// published batches are never uploaded again; an unconfirmed frozen batch
    /// is reconciled before any new work.
    ///
    /// # Errors
    /// Refuses a stale root, lost ownership, changed source or protocol error.
    pub fn publish_batch(&self, evidence: &Evidence) -> Result<InitialBatchOutcome, JoinError> {
        let mut opened = self.open(evidence)?;
        self.reconcile_frozen(&mut opened)?;
        if opened.remote.complete() {
            let view = Self::scope_view(&opened, evidence)?;
            return Ok(InitialBatchOutcome {
                published: false,
                songs: 0,
                records: 0,
                receipt: None,
                paused: vec![],
                status: view.status,
            });
        }
        let view = Self::scope_view(&opened, evidence)?;
        let mut paused = view.paused.clone();
        let mut selected: Vec<Uuid> = Vec::new();
        for id in &view.ready {
            if selected.len() >= self.batch_size.max(1) {
                break;
            }
            let Some(song) = opened.manifest.songs.get(id) else {
                continue;
            };
            match self.originals.open(self.root, &song.record.media_path)? {
                Some(_) => selected.push(*id),
                None => paused.push(*id),
            }
        }
        let mut records = self.records_for_batch(&opened, &selected)?;
        if selected.is_empty() && records.is_empty() {
            records = self.pending_playlists(&opened)?;
        }
        if records.is_empty() {
            let status = self.status(evidence)?;
            return Ok(InitialBatchOutcome {
                published: false,
                songs: 0,
                records: 0,
                receipt: None,
                paused,
                status,
            });
        }
        let (receipt, records) = self.publish_records(&mut opened, records, &selected)?;
        let status = self.status(evidence)?;
        Ok(InitialBatchOutcome {
            published: receipt.is_some(),
            songs: selected.len(),
            records,
            receipt,
            paused,
            status,
        })
    }

    fn reconcile_frozen(&self, opened: &mut Opened<'_>) -> Result<(), JoinError> {
        if opened.recovery.writer.frozen().is_none() {
            return Ok(());
        }
        let mut writer = opened.recovery.writer.clone();
        let publisher = Publisher {
            store: self.store,
            writer_id: self.writer_id,
            installation: self.installation,
        };
        let journal = &opened.journal;
        let recovery = &mut opened.recovery;
        let catalog = &mut opened.catalog;
        let progress = publisher
            .resume(
                catalog,
                &mut writer,
                Goal::Apply,
                |next| journal.save_writer(recovery, next),
                |_| Ok(()),
            )
            .map_err(publish_error)?;
        opened.remote = RemoteManifest::read(&opened.catalog)?;
        match progress {
            Progress::Confirmed(_) => Ok(()),
            Progress::Maintenance | Progress::Contended => Err(JoinError::UnconfirmedBatch),
        }
    }

    fn publish_records(
        &self,
        opened: &mut Opened<'_>,
        records: Vec<Record>,
        _selected: &[Uuid],
    ) -> Result<(Option<Receipt>, usize), JoinError> {
        if opened.recovery.writer.frozen().is_some() {
            return Err(JoinError::UnconfirmedBatch);
        }
        let mut writer = opened.recovery.writer.clone();
        if !writer.pending().is_empty() {
            return Err(JoinError::UnconfirmedBatch);
        }
        let mut ids = Vec::new();
        for record in records {
            let key = ObjectKey::of(&record);
            let base = opened.catalog.get(key).cloned();
            if base.as_ref() == Some(&record) {
                continue;
            }
            let intent = Intent {
                operation_id: operation_id(opened.scope, &record)?,
                base,
                local: record,
            };
            let id = intent.operation_id;
            writer.queue(intent)?;
            ids.push(id);
        }
        if ids.is_empty() {
            return Ok((None, 0));
        }
        let publisher = Publisher {
            store: self.store,
            writer_id: self.writer_id,
            installation: self.installation,
        };
        let journal = &opened.journal;
        let recovery = &mut opened.recovery;
        let catalog = &mut opened.catalog;
        let _prepared = publisher
            .freeze(catalog, &mut writer, &ids, |next| {
                journal.save_writer(recovery, next)
            })
            .map_err(publish_error)?;
        let progress = publisher
            .resume(
                catalog,
                &mut writer,
                Goal::Apply,
                |next| journal.save_writer(recovery, next),
                |_| Ok(()),
            )
            .map_err(publish_error)?;
        opened.remote = RemoteManifest::read(&opened.catalog)?;
        match progress {
            Progress::Confirmed(receipt) => Ok((Some(receipt), ids.len())),
            Progress::Maintenance | Progress::Contended => Err(JoinError::UnconfirmedBatch),
        }
    }
}

fn publish_error(error: PublishError) -> JoinError {
    match error {
        PublishError::Store(error) => JoinError::Store(error),
        PublishError::Protocol(error) => JoinError::Store(StoreError::Protocol(error)),
        PublishError::Persist(error) => JoinError::Core(error),
        PublishError::Conflict(_) => JoinError::Invalid("first-publication conflict".into()),
    }
}
