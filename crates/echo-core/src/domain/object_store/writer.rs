//! Private, recoverable outbox and the proof for a single in-flight batch.
//! Network decisions depend on explicit receipts, never on field equality.
mod artist;
mod installation;
use super::merge::merge_record;
use super::{
    check, ids, Digest, Document, Head, Mode, ObjectKey, Outcome, ProtocolError, Receipt, Record,
    Result,
};
pub use installation::Installation;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Business identity and the pre-edit observation. The intent hash deliberately
/// excludes publication IDs, page addresses, transport state and retry count.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    pub operation_id: Uuid,
    pub base: Option<Record>,
    pub local: Record,
}

impl Intent {
    #[must_use]
    pub fn key(&self) -> ObjectKey {
        ObjectKey::of(&self.local)
    }

    fn validate(&self) -> Result<()> {
        ids(&[self.operation_id])?;
        self.local.validate()?;
        if let Some(before) = &self.base {
            before.validate()?;
            check(ObjectKey::of(before) == self.key(), ProtocolError::Identity)?;
        }
        Ok(())
    }
}

/// A lost PUT or a crash between checkpoint and PUT are indistinguishable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenBatch {
    pub operations: Vec<Intent>,
    /// Only a generated cascade marker may be dropped after `NotApplied`. The
    /// original candidate remains identified by this directory operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletion_source: Option<Uuid>,
    pub batch_id: u64,
    pub intent_hash: Digest,
    pub condition: String,
    pub base: Head,
    pub candidate: Head,
    /// The actual merged values at this publication, which may include
    /// independent edits already received from other writers.
    pub merged: Vec<Record>,
    pub cancellation: Option<Cancellation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cancellation {
    pub base: Head,
    pub condition: String,
    pub candidate: Head,
}

/// The small, independently stored part of the writer. The frozen proof and
/// each changed intent may be persisted as separate directory records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriterCursor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) verifier: Option<Digest>,
    pub writer_id: Uuid,
    pub library_id: Uuid,
    pub generation: u64,
    pub observed_version: u64,
    pub observed_digest: Digest,
    pub last: Option<Receipt>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriterState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verifier: Option<Digest>,
    writer_id: Uuid,
    library_id: Uuid,
    generation: u64,
    observed_version: u64,
    observed_digest: Digest,
    last: Option<Receipt>,
    pending: Vec<Intent>,
    frozen: Option<FrozenBatch>,
}

fn receipt(head: &Head, writer: Uuid) -> Option<Receipt> {
    head.receipts
        .iter()
        .find(|r| r.writer_id == writer)
        .copied()
}

fn hash(writer: Uuid, batch: u64, operations: &[Intent]) -> Result<Digest> {
    let bytes = serde_json::to_vec(&("echo.intent.v1", writer, batch, operations))
        .map_err(|_| ProtocolError::Encoding)?;
    Ok(Digest::of(&bytes))
}

impl WriterState {
    /// Establish a previously unused writer. Existing IDs require recovery of
    /// the original evidence, never adoption of a remote sequence number.
    ///
    /// # Errors
    /// Refuses unproven or already active identities.
    fn new(installation: Installation, writer_id: Uuid, head: &Head) -> Result<Self> {
        ids(&[writer_id])?;
        check(receipt(head, writer_id).is_none(), ProtocolError::Identity)?;
        Ok(Self {
            verifier: Some(installation.verifier(writer_id, head.library_id, head.generation)),
            writer_id,
            library_id: head.library_id,
            generation: head.generation,
            observed_version: head.version,
            observed_digest: Digest::of(&head.encode()?),
            last: None,
            pending: vec![],
            frozen: None,
        })
    }

    #[must_use]
    pub const fn cursor(&self) -> WriterCursor {
        WriterCursor {
            verifier: self.verifier,
            writer_id: self.writer_id,
            library_id: self.library_id,
            generation: self.generation,
            observed_version: self.observed_version,
            observed_digest: self.observed_digest,
            last: self.last,
        }
    }

    /// # Errors
    /// Rejects incomplete, contradictory or corrupt evidence after replay.
    pub fn restore(
        cursor: WriterCursor,
        pending: Vec<Intent>,
        frozen: Option<FrozenBatch>,
    ) -> Result<Self> {
        let state = Self {
            verifier: cursor.verifier,
            writer_id: cursor.writer_id,
            library_id: cursor.library_id,
            generation: cursor.generation,
            observed_version: cursor.observed_version,
            observed_digest: cursor.observed_digest,
            last: cursor.last,
            pending,
            frozen,
        };
        state.validate()?;
        Ok(state)
    }

    #[must_use]
    pub const fn writer_id(&self) -> Uuid {
        self.writer_id
    }
    #[must_use]
    pub const fn library_id(&self) -> Uuid {
        self.library_id
    }
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }
    #[must_use]
    pub const fn last(&self) -> Option<Receipt> {
        self.last
    }
    #[must_use]
    pub fn pending(&self) -> &[Intent] {
        &self.pending
    }
    #[must_use]
    pub const fn frozen(&self) -> Option<&FrozenBatch> {
        self.frozen.as_ref()
    }

    /// Coalesce consecutive local edits, keeping the first common baseline.
    /// Any already frozen version remains immutable in `frozen`.
    ///
    /// # Errors
    /// Refuses unstable operation identities or invalid records.
    pub fn queue(&mut self, mut intent: Intent) -> Result<()> {
        intent.validate()?;
        if let Some(known) = self
            .pending
            .iter()
            .chain(self.frozen.iter().flat_map(|f| &f.operations))
            .find(|op| op.operation_id == intent.operation_id)
        {
            return check(known == &intent, ProtocolError::Identity);
        }
        if let Some(slot) = self.pending.iter_mut().find(|op| op.key() == intent.key()) {
            if matches!(intent.local, Record::Statistics { .. }) {
                // An older directory notification must never replace a newer
                // cumulative value, including while the first PUT is in flight.
                let merged =
                    merge_record(slot.base.as_ref(), Some(&slot.local), Some(&intent.local))?;
                intent.local = merged.value.ok_or(ProtocolError::Record)?;
                if intent.local == slot.local {
                    return Ok(());
                }
            }
            intent.base.clone_from(&slot.base);
            *slot = intent;
        } else {
            self.pending.push(intent);
        }
        Ok(())
    }

    /// Validate recovered private evidence before allowing it to drive a PUT.
    ///
    /// # Errors
    /// Rejects duplicate keys, missing pending work, sequence gaps and altered
    /// request/intent evidence.
    pub fn validate(&self) -> Result<()> {
        ids(&[self.writer_id, self.library_id])?;
        check(
            self.generation > 0 && self.observed_version > 0,
            ProtocolError::Version,
        )?;
        if let Some(last) = self.last {
            check(
                last.writer_id == self.writer_id
                    && last.batch_id > 0
                    && last.batch_id < last.result_version
                    && last.result_version <= self.observed_version,
                ProtocolError::Transition,
            )?;
        }
        let mut keys = BTreeSet::new();
        let mut operations = BTreeSet::new();
        for op in &self.pending {
            op.validate()?;
            check(
                keys.insert(op.key()) && operations.insert(op.operation_id),
                ProtocolError::Identity,
            )?;
        }
        if let Some(batch) = &self.frozen {
            if let Some(source) = batch.deletion_source {
                let [op] = batch.operations.as_slice() else {
                    return Err(ProtocolError::Identity);
                };
                ids(&[source])?;
                check(
                    op.base.is_none() && matches!(op.local, Record::Tombstone { .. }),
                    ProtocolError::Identity,
                )?;
            }
            let expected = self.next_receipt(&batch.base, &batch.operations, Outcome::Applied)?;
            check(
                !batch.condition.is_empty()
                    && batch.condition.len() <= 256
                    && !batch.operations.is_empty()
                    && batch.operations.len() == batch.merged.len()
                    && expected.batch_id == batch.batch_id
                    && expected.intent_hash == batch.intent_hash
                    && receipt(&batch.base, self.writer_id) == self.last
                    && receipt(&batch.candidate, self.writer_id) == Some(expected)
                    && batch.base.version == self.observed_version
                    && Digest::of(&batch.base.encode()?) == self.observed_digest,
                ProtocolError::Transition,
            )?;
            batch.base.validate_successor(&batch.candidate)?;
            let mut frozen_keys = BTreeSet::new();
            for (op, value) in batch.operations.iter().zip(&batch.merged) {
                op.validate()?;
                value.validate()?;
                check(
                    keys.contains(&op.key())
                        && frozen_keys.insert(op.key())
                        && ObjectKey::of(value) == op.key(),
                    ProtocolError::Identity,
                )?;
            }
            if let Some(cancel) = &batch.cancellation {
                cancel.base.validate_successor(&cancel.candidate)?;
                check(
                    !cancel.condition.is_empty()
                        && cancel.condition.len() <= 256
                        && cancel.base.version >= batch.base.version
                        && cancel.base.library_id == self.library_id
                        && cancel.base.generation == self.generation
                        && receipt(&cancel.base, self.writer_id) == self.last,
                    ProtocolError::Transition,
                )?;
                check(
                    receipt(&cancel.candidate, self.writer_id)
                        == Some(Receipt {
                            result: Outcome::NotApplied,
                            result_version: cancel.candidate.version,
                            ..expected
                        }),
                    ProtocolError::Transition,
                )?;
            }
        }
        Ok(())
    }

    /// # Errors
    /// Refuses a different binding, rollback, cloned writer, receipt mutation,
    /// or a missing predecessor. Only the last known receipt may be repeated.
    pub fn inspect(&self, head: &Head) -> Result<Option<Receipt>> {
        self.validate()?;
        let digest = Digest::of(&head.encode()?);
        check(
            head.library_id == self.library_id && head.generation == self.generation,
            ProtocolError::Identity,
        )?;
        check(
            head.version > self.observed_version
                || (head.version == self.observed_version && digest == self.observed_digest),
            ProtocolError::Transition,
        )?;
        let actual = receipt(head, self.writer_id);
        if actual == self.last {
            return Ok(None);
        }
        let batch = self.frozen.as_ref().ok_or(ProtocolError::Identity)?;
        let result = actual.ok_or(ProtocolError::Transition)?;
        check(
            result.batch_id == batch.batch_id
                && result.intent_hash == batch.intent_hash
                && result.result_version
                    == match result.result {
                        Outcome::Applied => batch.candidate.version,
                        Outcome::NotApplied => batch
                            .cancellation
                            .as_ref()
                            .map_or(batch.candidate.version, |c| c.candidate.version),
                    },
            ProtocolError::Identity,
        )?;
        if result.result_version == head.version {
            match result.result {
                Outcome::Applied => check(head == &batch.candidate, ProtocolError::Transition)?,
                Outcome::NotApplied => {
                    let base = batch.cancellation.as_ref().map_or(&batch.base, |c| &c.base);
                    base.validate_successor(head)?;
                    check(
                        head.indexes == base.indexes
                            && head.initial_publish == base.initial_publish,
                        ProtocolError::Transition,
                    )?;
                }
            }
        }
        Ok(Some(result))
    }

    fn next_receipt(&self, head: &Head, operations: &[Intent], result: Outcome) -> Result<Receipt> {
        check(
            head.library_id == self.library_id
                && head.generation == self.generation
                && head.mode != Mode::Maintenance
                && (head.mode != Mode::Initializing
                    || head.initial_publish.writer_id == self.writer_id),
            ProtocolError::Identity,
        )?;
        let batch_id = self
            .last
            .map_or(0, |r| r.batch_id)
            .checked_add(1)
            .ok_or(ProtocolError::Capacity)?;
        Ok(Receipt {
            writer_id: self.writer_id,
            batch_id,
            intent_hash: hash(self.writer_id, batch_id, operations)?,
            result,
            result_version: head.version.checked_add(1).ok_or(ProtocolError::Capacity)?,
        })
    }

    /// Construct a candidate's metadata before writing any immutable pages.
    ///
    /// # Errors
    /// Refuses changing a frozen batch, an unverified writer or an incompatible head.
    pub fn successor(&self, head: &Head, operations: &[Intent], result: Outcome) -> Result<Head> {
        check(
            self.inspect(head)?.is_none() && !operations.is_empty(),
            ProtocolError::Transition,
        )?;
        if let Some(batch) = &self.frozen {
            check(batch.operations == operations, ProtocolError::Transition)?;
        }
        let mut next = head.next()?;
        let terminal = self.next_receipt(head, operations, result)?;
        next.receipts.retain(|r| r.writer_id != self.writer_id);
        next.receipts.push(terminal);
        if head.mode == Mode::Initializing && result == Outcome::Applied {
            next.initial_publish.confirmed_batches = head
                .initial_publish
                .confirmed_batches
                .checked_add(1)
                .ok_or(ProtocolError::Capacity)?;
        }
        Ok(next)
    }

    pub(crate) fn frozen_copy(
        &self,
        condition: String,
        base: Head,
        candidate: Head,
        operations: Vec<Intent>,
        merged: Vec<Record>,
        deletion_source: Option<Uuid>,
    ) -> Result<Self> {
        let result = receipt(&candidate, self.writer_id).ok_or(ProtocolError::Transition)?;
        let mut next = self.clone();
        next.observe(&base)?;
        next.frozen = Some(FrozenBatch {
            deletion_source,
            operations,
            condition,
            base,
            candidate,
            merged,
            batch_id: result.batch_id,
            intent_hash: result.intent_hash,
            cancellation: None,
        });
        next.validate()?;
        Ok(next)
    }

    pub(crate) fn cancelling(&self, candidate: Cancellation) -> Result<Self> {
        let mut next = self.clone();
        next.frozen
            .as_mut()
            .ok_or(ProtocolError::Transition)?
            .cancellation = Some(candidate);
        next.validate()?;
        Ok(next)
    }

    /// Drop pending intents whose operation IDs are being replaced after a
    /// reliably terminated identity conflict. Never touches a frozen request.
    ///
    /// # Errors
    /// Rejects an active frozen batch or a corrupt remaining outbox.
    pub(crate) fn discard_pending(&mut self, operation_ids: &BTreeSet<Uuid>) -> Result<()> {
        check(self.frozen.is_none(), ProtocolError::Transition)?;
        self.pending
            .retain(|op| !operation_ids.contains(&op.operation_id));
        self.validate()
    }

    fn observe(&mut self, head: &Head) -> Result<()> {
        self.observed_version = head.version;
        self.observed_digest = Digest::of(&head.encode()?);
        Ok(())
    }

    /// Compute the next durable checkpoint. Do not install it in memory before
    /// the directory commit has succeeded.
    ///
    /// # Errors
    /// Requires a proven terminal receipt for exactly the frozen operations.
    pub fn confirmed(&self, head: &Head) -> Result<Self> {
        let terminal = self.inspect(head)?.ok_or(ProtocolError::Transition)?;
        let mut next = self.clone();
        let batch = next.frozen.take().ok_or(ProtocolError::Transition)?;
        // Generated deletion operations belong only to this conditional
        // request. Their original directory candidates survive NotApplied.
        if terminal.result == Outcome::NotApplied && batch.deletion_source.is_some() {
            let [marker] = batch.operations.as_slice() else {
                return Err(ProtocolError::Identity);
            };
            next.pending
                .retain(|op| op.operation_id != marker.operation_id);
        }
        if terminal.result == Outcome::Applied {
            let mut by_key: BTreeMap<_, _> = batch
                .operations
                .into_iter()
                .zip(batch.merged)
                .map(|(op, value)| (op.key(), (op, value)))
                .collect();
            let mut pending = Vec::with_capacity(next.pending.len());
            for mut op in next.pending {
                if let Some((covered, merged)) = by_key.remove(&op.key()) {
                    if op.operation_id == covered.operation_id {
                        continue;
                    }
                    // The user's second edit may still contain old copies of
                    // unrelated fields changed by other writers before CAS.
                    let rebased =
                        merge_record(Some(&covered.local), Some(&op.local), Some(&merged))?;
                    if rebased.conflict.is_none() {
                        op.local = rebased.value.ok_or(ProtocolError::Record)?;
                        op.base = Some(merged);
                    } else {
                        // Retain the original comparison point for the next
                        // conflict preview rather than accepting either value.
                        op.base = Some(covered.local);
                    }
                }
                pending.push(op);
            }
            next.pending = pending;
        }
        next.observe(head)?;
        next.last = Some(terminal);
        Ok(next)
    }
}
