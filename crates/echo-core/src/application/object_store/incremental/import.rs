//! Original completion, identity recheck and publication form one ordered
//! import path. Claims decide who sends bytes; the verified root decides which
//! shared song UUID is allowed to appear. Neither decision substitutes for the
//! other, and a frozen batch is never replanned onto a newer identity.
mod prepare;
mod resume;

use self::prepare::PrepareResult;
use self::resume::FrozenStep;
use super::{Error as IncrementalError, Incremental};
use crate::application::object_store::claims::{
    ClaimError, ClaimOutcome, ReclaimOutcome, TransferPlan, TransferState, UploadClaims,
};
use crate::application::object_store::identity::Evidence;
use crate::application::object_store::publication::{PublishError, Publisher};
use crate::application::object_store::recovery::Journal;
use crate::application::object_store::{Catalog, ObjectKey};
use crate::application::ports::object_store::claims::{ClaimStore, OriginalTransfer};
use crate::application::ports::object_store::{StoreError, VersionStore};
use crate::domain::library::DeviceId;
use crate::domain::object_store::{Digest, Mode, ProtocolError, Record, Resource, ResourceKind};
use crate::error::Error as LocalError;
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error(transparent)]
    Incremental(#[from] IncrementalError),
    #[error(transparent)]
    Claim(#[from] ClaimError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error(transparent)]
    Core(#[from] LocalError),
    #[error("object store library is not in shared publishing mode")]
    NotShared,
    #[error("object store writer does not own this binding")]
    Writer,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportItem {
    pub local: Uuid,
    pub mime: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImportStatus {
    Published,
    Frozen,
    Waiting,
    Review,
    Contended,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportOutcome {
    pub status: ImportStatus,
    pub mappings: BTreeMap<Uuid, Uuid>,
    pub batches: usize,
    pub reclaim: Vec<(Digest, ReclaimOutcome)>,
    pub review: Vec<Uuid>,
    pub waiting: Vec<Digest>,
}

pub struct TransferReport {
    pub resources: Vec<Resource>,
    pub outcomes: Vec<(Digest, Result<ClaimOutcome, ClaimError>)>,
}

impl TransferReport {
    #[must_use]
    pub fn waiting(&self) -> bool {
        self.outcomes
            .iter()
            .any(|(_, result)| matches!(result, Ok(ClaimOutcome::Waiting { .. })))
    }

    #[must_use]
    pub fn failed(&self) -> bool {
        self.outcomes.iter().any(|(_, result)| result.is_err())
    }
}

pub struct Import<'a> {
    pub journal: Journal<'a>,
    pub store: &'a dyn VersionStore,
    pub claims: &'a dyn ClaimStore,
    pub upload: &'a UploadClaims<'a>,
    pub publisher: &'a Publisher<'a>,
    pub writer_may_delete_claims: bool,
}

impl Import<'_> {
    /// Transfer only missing originals through the per-digest claim plan.
    /// Trusted resource-index hits never issue a claim request.
    ///
    /// # Errors
    /// Rejects a non-shared root, inconsistent resources or a claim protocol
    /// failure. A waiting peer is reported in [`TransferReport::outcomes`].
    pub fn transfer(
        &self,
        state: &mut TransferState,
        evidence: &Evidence,
        items: &[ImportItem],
        transfer: &mut dyn OriginalTransfer,
    ) -> Result<TransferReport, ImportError> {
        let catalog = Catalog::load(self.store)?;
        self.check_root(&catalog)?;
        let space = catalog.snapshot().head.resource_space_id;
        let resources = Self::resources(space, evidence, items)?;
        if resources.is_empty() {
            return Ok(TransferReport {
                resources,
                outcomes: Vec::new(),
            });
        }
        let plan = TransferPlan::new(self.journal.scope.shared, space, resources)?;
        let resources: Vec<_> = plan.iter().map(|task| task.resource.clone()).collect();
        // A published original keeps its historical resource-space key after
        // maintenance rotates the head space; only the content identity matters.
        let mut trusted = |resource: &Resource| {
            catalog
                .get(ObjectKey::resource(resource.digest))
                .is_some_and(|record| {
                    matches!(record, Record::Resource { resource: current }
                        if current.digest == resource.digest
                            && current.kind == resource.kind
                            && current.byte_len == resource.byte_len
                            && current.mime == resource.mime)
                })
        };
        let outcomes = self.upload.run_batch(state, &plan, &mut trusted, transfer);
        Ok(TransferReport {
            resources,
            outcomes,
        })
    }

    /// Recheck identities, admit ready records and freeze the exact batch
    /// without sending a root request. Used when two devices must both hold a
    /// frozen new identity before either publishes.
    ///
    /// # Errors
    /// Rejects stale previews, missing original evidence or an already frozen
    /// conflicting identity.
    pub fn freeze(
        &self,
        evidence: &Evidence,
        items: &[ImportItem],
        device: DeviceId,
    ) -> Result<ImportOutcome, ImportError> {
        let pass = Incremental::open(&self.journal, self.store)?;
        self.check_root(pass.catalog())?;
        if pass.state().writer.frozen().is_some() {
            return Ok(Self::outcome(
                &pass,
                items,
                ImportStatus::Frozen,
                0,
                Vec::new(),
                Vec::new(),
                self.waiting(&pass, evidence, items),
            ));
        }
        let mut local_songs = BTreeMap::new();
        match self.prepare(pass, evidence, items, device, &mut local_songs)? {
            PrepareResult::Review(locals) => Ok(Self::outcome(
                &Incremental::open(&self.journal, self.store)?,
                items,
                ImportStatus::Review,
                0,
                Vec::new(),
                locals,
                Vec::new(),
            )),
            PrepareResult::Ready(pass) => {
                let (pass, frozen) =
                    (*pass).freeze_ready(&self.journal, self.publisher, |resource| {
                        self.original_status(resource)
                    })?;
                let status = if frozen {
                    ImportStatus::Frozen
                } else {
                    ImportStatus::Waiting
                };
                Ok(Self::outcome(
                    &pass,
                    items,
                    status,
                    0,
                    Vec::new(),
                    Vec::new(),
                    self.waiting(&pass, evidence, items),
                ))
            }
        }
    }

    /// Recheck the latest root, reconcile any frozen batch, publish only the
    /// verified identity and finally reclaim completed claims when allowed.
    ///
    /// # Errors
    /// Propagates durable, protocol or storage failures. Waiting and identity
    /// review are returned as outcomes rather than errors.
    pub fn publish(
        &self,
        evidence: &Evidence,
        items: &[ImportItem],
        device: DeviceId,
    ) -> Result<ImportOutcome, ImportError> {
        let mut batches = 0usize;
        let mut attempts = 0usize;
        let mut review = Vec::new();
        let mut contended = false;
        let mut local_songs = BTreeMap::new();
        loop {
            attempts += 1;
            if attempts > 8 {
                contended = true;
                break;
            }
            let pass = Incremental::open(&self.journal, self.store)?;
            self.check_root(pass.catalog())?;
            if pass.state().writer.frozen().is_some() {
                match self.resume_frozen(pass, evidence, items, device, &mut local_songs)? {
                    FrozenStep::Continue => continue,
                    FrozenStep::Review(locals) => {
                        review = locals;
                        break;
                    }
                    FrozenStep::Contended => {
                        contended = true;
                        break;
                    }
                }
            }
            let pass = match self.prepare(pass, evidence, items, device, &mut local_songs)? {
                PrepareResult::Ready(pass) => *pass,
                PrepareResult::Review(locals) => {
                    review = locals;
                    break;
                }
            };
            match pass.publish_ready_counted(&self.journal, self.publisher, |resource| {
                self.original_status(resource)
            }) {
                Ok((_, true)) => batches += 1,
                Ok((_, false)) => break,
                Err(
                    IncrementalError::Store(StoreError::Changed | StoreError::Unknown)
                    | IncrementalError::Publish(PublishError::Store(
                        StoreError::Changed | StoreError::Unknown,
                    )),
                ) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let pass = Incremental::open(&self.journal, self.store)?;
        let waiting = self.waiting(&pass, evidence, items);
        let status = if !review.is_empty() {
            ImportStatus::Review
        } else if contended {
            ImportStatus::Contended
        } else if !waiting.is_empty() || !pass.state().writer.pending().is_empty() {
            ImportStatus::Waiting
        } else {
            ImportStatus::Published
        };
        let reclaim = self.reclaim(&pass, evidence, items)?;
        Ok(Self::outcome(
            &pass, items, status, batches, reclaim, review, waiting,
        ))
    }

    /// Transfer missing originals, then publish with identity recheck.
    ///
    /// # Errors
    /// Propagates the first transfer failure before any catalog publication.
    pub fn run(
        &self,
        state: &mut TransferState,
        evidence: &Evidence,
        items: &[ImportItem],
        transfer: &mut dyn OriginalTransfer,
        device: DeviceId,
    ) -> Result<ImportOutcome, ImportError> {
        let report = self.transfer(state, evidence, items, transfer)?;
        if let Some((_, Err(error))) = report.outcomes.iter().find(|(_, result)| result.is_err()) {
            return Err((*error).into());
        }
        self.publish(evidence, items, device)
    }

    fn resources(
        space: Uuid,
        evidence: &Evidence,
        items: &[ImportItem],
    ) -> Result<Vec<Resource>, ImportError> {
        let mut resources = Vec::new();
        for item in items {
            if evidence.uncertain.contains(&item.local) {
                continue;
            }
            let Some(audio) = evidence.verified.get(&item.local) else {
                continue;
            };
            let resource = Resource {
                digest: audio.digest,
                byte_len: audio.byte_len,
                resource_space_id: space,
                kind: ResourceKind::Audio,
                mime: item.mime.clone(),
                songs: vec![item.local],
            };
            Record::Resource {
                resource: resource.clone(),
            }
            .validate()?;
            resources.push(resource);
        }
        Ok(resources)
    }

    fn check_root(&self, catalog: &Catalog) -> Result<(), ImportError> {
        let head = &catalog.snapshot().head;
        let scope = self.journal.scope;
        if head.library_id != scope.shared {
            return Err(ImportError::NotShared);
        }
        if head.generation != scope.generation {
            return Err(ImportError::NotShared);
        }
        if head.mode != Mode::Normal || !head.initial_publish.complete {
            return Err(ImportError::NotShared);
        }
        if scope.writer != self.publisher.writer_id {
            return Err(ImportError::Writer);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn outcome(
        pass: &Incremental,
        items: &[ImportItem],
        status: ImportStatus,
        batches: usize,
        reclaim: Vec<(Digest, ReclaimOutcome)>,
        review: Vec<Uuid>,
        waiting: Vec<Digest>,
    ) -> ImportOutcome {
        let mut mappings = BTreeMap::new();
        for item in items {
            if let Some(mapping) = pass.identities().by_local(item.local) {
                mappings.insert(item.local, mapping.shared);
            }
        }
        ImportOutcome {
            status,
            mappings,
            batches,
            reclaim,
            review,
            waiting,
        }
    }
}
