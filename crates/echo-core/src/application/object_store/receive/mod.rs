//! Receive one immutable original and its dependent directory operation.
//! A retry must supply the same operation and after-images. Its directory
//! receipt always takes precedence over a private transfer checkpoint.
mod stream;
use super::recovery::Journal;
use crate::application::ports::object_store::{
    download::{DownloadFiles, DownloadIntent},
    ContentStore, StoreError,
};
use crate::application::ports::{LibraryRepository, ProjectionReplayMode};
use crate::domain::entities::RootAvailability;
use crate::domain::library::durability::{
    ChangeOrigin, CommitOutcome, CommitStatus, LibraryBatch, LibraryReplay,
};
use crate::domain::library::{PortableRecord, PortableRecordDocument, PortableSerialize};
use crate::domain::object_store::journal::{LocalKey, Recovery};
use crate::domain::object_store::{Record, Resource, ResourceKind};
use crate::error::Error as Local;
use std::io;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Local(Local),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("download paused because the destination is full")]
    Full,
}

impl From<Local> for Error {
    fn from(error: Local) -> Self {
        match &error {
            Local::Io { source, .. } if source.kind() == io::ErrorKind::StorageFull => Self::Full,
            _ => Self::Local(error),
        }
    }
}
impl Error {
    fn write(source: io::Error) -> Self {
        Local::io("stage object-store content", source, "echo/tmp").into()
    }
}

type Result<T> = std::result::Result<T, Error>;

pub struct Receiver<'a> {
    pub journal: &'a Journal<'a>,
    pub libraries: &'a dyn LibraryRepository,
    pub files: &'a dyn DownloadFiles,
    pub store: &'a dyn ContentStore,
}

impl Receiver<'_> {
    /// Fetch outside the writer guard, then revalidate local ownership and
    /// publish before committing the original and its associations together.
    ///
    /// # Errors
    /// A changed binding, stale record, unowned file, interrupted transfer or
    /// failed projection leaves the operation available for reconciliation.
    pub fn receive(&self, resource: &Resource, batch: &LibraryBatch) -> Result<CommitOutcome> {
        let journal = self.journal;
        let root = journal.root;
        let durable = journal.control.durability().ok_or_else(stale)?;
        let mut intent = self.intent(resource, batch)?;
        self.active()?;
        let committed = durable.read_operation(root, batch.operation_id)?;
        let replay = durable.replay_projection(root, ProjectionReplayMode::Materialize)?;
        self.binding(&replay)?;
        let outcome = if let Some(commit) = committed {
            if commit.batch != *batch {
                return Err(stale().into());
            }
            journal
                .projection
                .project_library_commits(root, &replay)
                .map_err(|error| {
                    Local::saved_pending_projection(
                        crate::OperationId::from_uuid(batch.operation_id),
                        error,
                    )
                })?;
            CommitOutcome {
                operation_id: batch.operation_id,
                library_commit_seq: commit.library_commit_seq,
                status: CommitStatus::Complete,
                reason: None,
            }
        } else {
            intent.previous = self.expected(batch, &replay)?;
            drop(replay);
            let mut slot = self.files.stage(&intent)?;
            stream::fetch(self.store, &mut *slot, resource, || {
                let current = durable.replay_projection(root, ProjectionReplayMode::ReadOnly)?;
                self.binding(&current)?;
                self.expected(batch, &current)?;
                Ok(())
            })?;
            journal
                .commit_checked(batch, |replay| {
                    self.binding(replay)?;
                    self.expected(batch, replay)?;
                    slot.publish()?;
                    self.active()?;
                    self.expected(batch, replay)?;
                    slot.verify()
                })?
                .0
        };
        self.files
            .complete(root, batch.operation_id, &intent.batch_digest)?;
        Ok(outcome)
    }

    fn active(&self) -> std::result::Result<(), Local> {
        let active = self.libraries.active_root()?.ok_or_else(stale)?;
        if active.id() != self.journal.root
            || !active.write_capable()
            || active.availability() != RootAvailability::Available
        {
            return Err(stale());
        }
        self.journal.check()
    }

    fn binding(&self, replay: &LibraryReplay) -> std::result::Result<(), Local> {
        self.active()?;
        let state = Recovery::read(self.journal.scope, replay.states())?.ok_or_else(stale)?;
        self.journal.authorize(&state)
    }

    fn expected(
        &self,
        batch: &LibraryBatch,
        replay: &LibraryReplay,
    ) -> std::result::Result<Option<(String, String)>, Local> {
        let mut previous = None;
        for item in &batch.expected {
            // An interactive writer may already have committed an edit while
            // its materialized record still has the original bytes.
            let key = LocalKey {
                kind: item.kind,
                id: item.object_uuid,
            };
            let current = replay
                .checkpoint
                .iter()
                .flat_map(|image| &image.records)
                .chain(
                    replay
                        .commits
                        .iter()
                        .flat_map(|commit| &commit.batch.records),
                )
                .rev()
                .find(|record| LocalKey::of(record.record()) == key);
            if let Some(record) = current {
                if record.record().is_tombstone()
                    || Some(record.content_hash()?) != item.content_hash
                {
                    return Err(stale());
                }
            }
            let document = self.journal.control.read_record_document(
                self.journal.root,
                item.kind,
                &item.object_uuid.to_string(),
            )?;
            if document
                .as_ref()
                .map(PortableSerialize::content_hash)
                .transpose()?
                != item.content_hash
            {
                return Err(stale());
            }
            if let Some(PortableRecord::Song(song)) =
                document.as_ref().map(PortableRecordDocument::record)
            {
                if previous.is_some() {
                    return Err(stale());
                }
                previous = Some((
                    song.media_path.as_str().to_owned(),
                    song.content_hash.clone(),
                ));
            }
        }
        Ok(previous)
    }

    fn intent(&self, resource: &Resource, batch: &LibraryBatch) -> Result<DownloadIntent> {
        batch.validate()?;
        Record::Resource {
            resource: resource.clone(),
        }
        .validate()
        .map_err(StoreError::from)?;
        let journal = self.journal;
        if batch.origin != ChangeOrigin::Remote
            || batch.library_id != journal.scope.local
            || batch.records.iter().any(|r| {
                let key = LocalKey::of(r.record());
                !batch
                    .expected
                    .iter()
                    .any(|e| (e.kind, e.object_uuid) == (key.kind, key.id))
            })
        {
            return Err(stale().into());
        }
        // Private progress is only accepted through Incremental's checked
        // range transaction, never from a caller-provided download request.
        if !batch.state.is_empty() {
            return Err(stale().into());
        }
        let hash = resource.digest.to_string();
        let destination = batch
            .resources
            .iter()
            .find(|r| r.content_hash == hash && r.byte_length == resource.byte_len)
            .ok_or_else(stale)?;
        let target = &destination.relative_path;
        let mut songs = batch.records.iter().filter_map(|r| match r.record() {
            PortableRecord::Song(song) => Some(song),
            _ => None,
        });
        let valid = match resource.kind {
            ResourceKind::Audio => {
                target.starts_with("media/")
                    && songs
                        .next()
                        .is_some_and(|s| s.media_path.as_str() == target && s.content_hash == hash)
                    && songs.next().is_none()
            }
            ResourceKind::Image | ResourceKind::Lyrics => *target == format!("echo/assets/{hash}"),
        };
        if !valid {
            return Err(stale().into());
        }
        Ok(DownloadIntent {
            root: journal.root,
            scope: journal.scope,
            operation: batch.operation_id,
            batch_digest: batch.digest()?,
            expected: batch.expected.clone(),
            mime: resource.mime.clone(),
            resource_space: resource.resource_space_id,
            destination: destination.clone(),
            previous: None,
        })
    }
}

fn stale() -> Local {
    Local::conflict("download binding, ownership or record precondition changed")
}
