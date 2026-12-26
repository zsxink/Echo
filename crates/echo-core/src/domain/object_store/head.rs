//! The mutable publication point and metadata carried by every successor.
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    check, ids, version, Digest, Document, IndexRef, Kind, ProtocolError, Result, FORMAT_VERSION,
    MAX_HEAD_BYTES, MAX_INDEX_BYTES,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Initializing,
    Normal,
    Maintenance,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaintenancePurpose {
    Repair,
    Cleanup,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Maintenance {
    pub task_id: Uuid,
    pub purpose: MaintenancePurpose,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitialPublish {
    pub writer_id: Uuid,
    pub scope_version: u64,
    pub confirmed_batches: u64,
    pub complete: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Applied,
    NotApplied,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub writer_id: Uuid,
    pub batch_id: u64,
    pub intent_hash: Digest,
    pub result: Outcome,
    pub result_version: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Head {
    pub format_version: u32,
    pub min_reader_version: u32,
    pub min_writer_version: u32,
    pub library_id: Uuid,
    pub generation: u64,
    pub version: u64,
    pub publish_id: Uuid,
    pub resource_space_id: Uuid,
    pub mode: Mode,
    pub maintenance: Option<Maintenance>,
    pub initial_publish: InitialPublish,
    pub indexes: Vec<IndexRef>,
    pub receipts: Vec<Receipt>,
}

impl Head {
    /// Allocate a fresh resource space that differs from the previous one.
    /// The protocol forbids reusing a space after maintenance; UUID v4 makes
    /// accidental reuse with any historical space negligible.
    #[must_use]
    pub fn fresh_resource_space_id(previous: Uuid) -> Uuid {
        loop {
            let candidate = Uuid::new_v4();
            if !candidate.is_nil() && candidate != previous {
                return candidate;
            }
        }
    }

    #[must_use]
    pub fn initial(library_id: Uuid, writer_id: Uuid) -> Self {
        Self {
            format_version: FORMAT_VERSION,
            min_reader_version: FORMAT_VERSION,
            min_writer_version: FORMAT_VERSION,
            library_id,
            generation: 1,
            version: 1,
            publish_id: Uuid::new_v4(),
            resource_space_id: Uuid::new_v4(),
            mode: Mode::Initializing,
            maintenance: None,
            initial_publish: InitialPublish {
                writer_id,
                scope_version: 1,
                confirmed_batches: 0,
                complete: false,
            },
            indexes: Vec::new(),
            receipts: Vec::new(),
        }
    }

    /// Enter exclusive maintenance without changing the published tree.
    ///
    /// # Errors
    /// Rejects non-normal roots, nil task IDs and invalid successors.
    pub fn enter_maintenance(&self, task_id: Uuid, purpose: MaintenancePurpose) -> Result<Self> {
        self.validate()?;
        check(
            self.mode == Mode::Normal && !task_id.is_nil(),
            ProtocolError::Transition,
        )?;
        let mut next = self.next()?;
        next.mode = Mode::Maintenance;
        next.maintenance = Some(Maintenance { task_id, purpose });
        self.validate_successor(&next)?;
        Ok(next)
    }

    /// Exit maintenance with a fresh resource space and publication ID.
    /// The caller must not reuse any previous space or page publication ID.
    ///
    /// # Errors
    /// Rejects a root that is not in maintenance or an invalid successor.
    pub fn exit_maintenance(&self) -> Result<Self> {
        let space = Self::fresh_resource_space_id(self.resource_space_id);
        self.exit_maintenance_with_space(space)
    }

    /// Exit maintenance using a caller-selected fresh resource space. This is
    /// the shared entry point for repair, which creates new objects in that
    /// space before publishing the successor.
    ///
    /// # Errors
    /// Rejects a root that is not in maintenance, a reused space or an
    /// invalid successor.
    pub fn exit_maintenance_with_space(&self, resource_space_id: Uuid) -> Result<Self> {
        self.validate()?;
        check(
            self.mode == Mode::Maintenance
                && self.maintenance.is_some()
                && !resource_space_id.is_nil()
                && resource_space_id != self.resource_space_id,
            ProtocolError::Transition,
        )?;
        let mut next = self.next()?;
        next.mode = Mode::Normal;
        next.maintenance = None;
        next.resource_space_id = resource_space_id;
        self.validate_successor(&next)?;
        Ok(next)
    }

    /// Start a new candidate. Retry a lost response with the same candidate
    /// bytes, never by allocating an additional publication ID.
    ///
    /// # Errors
    /// Refuses unsupported writers and exhausted version numbers.
    pub fn next(&self) -> Result<Self> {
        self.validate()?;
        version(self.min_writer_version)?;
        let mut next = self.clone();
        next.version = self.version.checked_add(1).ok_or(ProtocolError::Capacity)?;
        next.publish_id = Uuid::new_v4();
        Ok(next)
    }

    /// Validate an adjacent conditional replacement. A generation change
    /// instead requires a new, explicitly reconciled baseline.
    ///
    /// # Errors
    /// Rejects rollback, changing an active namespace, unguarded maintenance
    /// transitions, and loss or mutation of prior receipts.
    pub fn validate_successor(&self, next: &Self) -> Result<()> {
        self.validate()?;
        next.validate()?;
        version(self.min_writer_version)?;
        version(next.min_writer_version)?;
        let before = self.initial_publish;
        let after = next.initial_publish;
        check(
            self.library_id == next.library_id
                && self.generation == next.generation
                && self.version.checked_add(1) == Some(next.version)
                && self.publish_id != next.publish_id
                && before.writer_id == after.writer_id
                && after.scope_version >= before.scope_version
                && after.scope_version - before.scope_version <= 1
                && after.confirmed_batches >= before.confirmed_batches
                && after.confirmed_batches - before.confirmed_batches <= 1
                && (!before.complete || before == after),
            ProtocolError::Transition,
        )?;
        let rotated = self.resource_space_id != next.resource_space_id;
        check(
            match (self.mode, next.mode) {
                (Mode::Initializing, Mode::Initializing | Mode::Normal)
                | (Mode::Normal, Mode::Normal) => !rotated,
                (Mode::Normal, Mode::Maintenance) => {
                    !rotated && self.indexes == next.indexes && self.receipts == next.receipts
                }
                (Mode::Maintenance, Mode::Normal) => {
                    rotated
                        && self.receipts == next.receipts
                        && self.maintenance.is_some_and(|task| match task.purpose {
                            MaintenancePurpose::Cleanup => self.indexes == next.indexes,
                            MaintenancePurpose::Repair => {
                                let unchanged = |entry: &&IndexRef| entry.kind != Kind::Resource;
                                self.indexes
                                    .iter()
                                    .filter(unchanged)
                                    .eq(next.indexes.iter().filter(unchanged))
                                    && self.indexes.iter().any(|i| i.kind == Kind::Resource)
                                        == next.indexes.iter().any(|i| i.kind == Kind::Resource)
                            }
                        })
                }
                _ => false,
            },
            ProtocolError::Transition,
        )?;
        if self.mode != Mode::Maintenance
            && (self.indexes != next.indexes || before.confirmed_batches != after.confirmed_batches)
        {
            check(
                next.receipts.iter().any(|receipt| {
                    receipt.result == Outcome::Applied && receipt.result_version == next.version
                }),
                ProtocolError::Transition,
            )?;
        }
        self.validate_receipts(next)
    }

    fn validate_receipts(&self, next: &Self) -> Result<()> {
        let before = self.initial_publish;
        let after = next.initial_publish;
        for prior in &self.receipts {
            check(
                next.receipts.iter().any(|r| r.writer_id == prior.writer_id),
                ProtocolError::Transition,
            )?;
        }
        let mut changed = false;
        let result_version = next.version;
        for receipt in &next.receipts {
            let previous = self
                .receipts
                .iter()
                .find(|r| r.writer_id == receipt.writer_id);
            if previous == Some(receipt) {
                continue;
            }
            check(
                !changed
                    && previous.map_or(0, |r| r.batch_id).checked_add(1) == Some(receipt.batch_id)
                    && receipt.result_version == result_version
                    && (self.mode != Mode::Initializing || receipt.writer_id == before.writer_id)
                    && (receipt.result == Outcome::Applied
                        || (self.indexes == next.indexes && before == after)),
                ProtocolError::Transition,
            )?;
            changed = true;
        }
        Ok(())
    }
}

impl Document for Head {
    const MAX_BYTES: usize = MAX_HEAD_BYTES;

    fn validate(&self) -> Result<()> {
        version(self.format_version)?;
        version(self.min_reader_version)?;
        check(self.min_writer_version > 0, ProtocolError::Version)?;
        let initial = &self.initial_publish;
        ids(&[
            self.library_id,
            self.publish_id,
            self.resource_space_id,
            initial.writer_id,
        ])?;
        check(
            self.generation > 0
                && self.version > 0
                && initial.scope_version > 0
                && initial.confirmed_batches < self.version
                && (self.mode == Mode::Initializing) != initial.complete
                && (self.mode == Mode::Maintenance) == self.maintenance.is_some(),
            ProtocolError::Transition,
        )?;
        if let Some(maintenance) = &self.maintenance {
            ids(&[maintenance.task_id])?;
        }
        let mut kinds = BTreeSet::new();
        let mut keys = BTreeSet::new();
        for index in &self.indexes {
            index.page.validate(MAX_INDEX_BYTES)?;
            check(
                kinds.insert(index.kind) && keys.insert(&index.page.key),
                ProtocolError::Reference,
            )?;
        }
        let mut writers = BTreeSet::new();
        let mut results = BTreeSet::new();
        for receipt in &self.receipts {
            ids(&[receipt.writer_id])?;
            check(
                receipt.batch_id > 0
                    && receipt.batch_id < receipt.result_version
                    && receipt.result_version <= self.version
                    && writers.insert(receipt.writer_id)
                    && results.insert(receipt.result_version)
                    && (initial.complete || initial.writer_id == receipt.writer_id),
                ProtocolError::Identity,
            )?;
        }
        Ok(())
    }
}
