//! Verified catalog of a single binding. Holds a rebuildable object index, not
//! raw page bodies. A new root becomes visible only after all changed references
//! validate. The caller persists local application progress separately.
pub mod batching;
pub mod claims;
pub mod evidence;
pub mod identity;
pub mod incremental;
pub mod join;
pub mod maintenance;
mod plan;
pub mod presentation;
pub mod publication;
pub mod receive;
pub mod recovery;
pub use crate::domain::object_store::ObjectKey;
pub use plan::{Change, Prepared};

use crate::application::ports::object_store::{Snapshot, StoreError, StoreResult, VersionStore};
use crate::domain::object_store::{
    Changes, Document, Graph, Head, IndexRef, Kind, PageRange, PageRef, ProtocolError, Record,
    TypeIndex,
};
use std::collections::BTreeMap;

pub struct Catalog {
    snapshot: Snapshot,
    indexes: BTreeMap<Kind, TypeIndex>,
    graph: Graph,
}

#[derive(Default)]
struct Delta {
    indexes: BTreeMap<Kind, Option<TypeIndex>>,
    changes: Changes,
}

impl Catalog {
    /// Load the current published tree, rejecting missing or invalid references.
    ///
    /// # Errors
    /// Returns `Changed` if maintenance retired a page during the read. A
    /// missing page under an unchanged head is a corrupt publication.
    pub fn load(store: &dyn VersionStore) -> StoreResult<Self> {
        let snapshot = store.head(None)?.ok_or(StoreError::Invalid)?;
        Self::read(store, snapshot)
    }

    /// Traverse an already observed head, e.g. under an exclusive maintenance
    /// condition. No implicit switch to a later version occurs.
    ///
    /// # Errors
    /// Rejects corrupt or incomplete trees before exposing any records.
    pub fn read(store: &dyn VersionStore, snapshot: Snapshot) -> StoreResult<Self> {
        snapshot.head.validate()?;
        let mut catalog = Self {
            snapshot,
            indexes: BTreeMap::new(),
            graph: Graph::default(),
        };
        let mut delta = Delta::default();
        for reference in &catalog.snapshot.head.indexes {
            catalog.read_index(store, &catalog.snapshot, reference, &mut delta)?;
        }
        catalog
            .graph
            .validate(&catalog.snapshot.head, &delta.changes)?;
        catalog.install(delta);
        Ok(catalog)
    }

    #[must_use]
    pub const fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    #[must_use]
    pub fn get(&self, key: ObjectKey) -> Option<&Record> {
        self.graph.records.get(&key)
    }

    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.graph.records.values()
    }

    #[must_use]
    pub fn index(&self, kind: Kind) -> Option<&TypeIndex> {
        self.indexes.get(&kind)
    }

    /// Compare against the last verified version. No-change costs one request.
    /// Removed pages are compared to the local records, never read remotely.
    ///
    /// # Errors
    /// A rollback, binding change, contradictory receipt or damaged page leaves
    /// the previous verified catalog untouched.
    pub fn refresh(&mut self, store: &dyn VersionStore) -> StoreResult<Vec<ObjectKey>> {
        let Some(latest) = store.head(Some(&self.snapshot.token))? else {
            return Ok(Vec::new());
        };
        let delta = self.difference(store, &latest, &[])?;
        let changed = delta.changes.keys().copied().collect();
        self.install(delta);
        self.snapshot = latest;
        Ok(changed)
    }

    fn difference(
        &self,
        store: &dyn VersionStore,
        latest: &Snapshot,
        incomplete: &[Kind],
    ) -> StoreResult<Delta> {
        verify_progress(&self.snapshot.head, &latest.head)?;
        let mut delta = Delta::default();
        for (&kind, index) in &self.indexes {
            if !latest.head.indexes.iter().any(|r| r.kind == kind) {
                for range in &index.ranges {
                    self.mark_removed(kind, range, &mut delta.changes);
                }
                delta.indexes.insert(kind, None);
            }
        }
        for reference in &latest.head.indexes {
            if incomplete.contains(&reference.kind)
                || !self.snapshot.head.indexes.contains(reference)
            {
                self.read_index(store, latest, reference, &mut delta)?;
            }
        }
        self.graph.validate(&latest.head, &delta.changes)?;
        Ok(delta)
    }

    fn install(&mut self, delta: Delta) {
        for (kind, index) in delta.indexes {
            if let Some(index) = index {
                self.indexes.insert(kind, index);
            } else {
                self.indexes.remove(&kind);
            }
        }
        self.graph.apply(delta.changes);
    }

    fn mark_removed(&self, kind: Kind, range: &PageRange, edits: &mut Changes) {
        for (&key, _) in self.graph.records.range(bounds(kind, range)) {
            edits.insert(key, None);
        }
    }

    fn read_index(
        &self,
        store: &dyn VersionStore,
        snapshot: &Snapshot,
        reference: &IndexRef,
        delta: &mut Delta,
    ) -> StoreResult<()> {
        let kind = reference.kind;
        let bytes = fetch(store, snapshot, &reference.page)?;
        let index = reference.page.read::<TypeIndex>(&bytes)?;
        if index.kind != kind {
            return Err(ProtocolError::Reference.into());
        }
        let old = self.index(kind);
        if let Some(old) = old {
            for range in &old.ranges {
                if !contains(&index, range) {
                    self.mark_removed(kind, range, &mut delta.changes);
                }
            }
        }
        for range in &index.ranges {
            if old.is_some_and(|old| contains(old, range)) {
                continue;
            }
            let body = fetch(store, snapshot, &range.page)?;
            let page = range.read(kind, &body)?;
            for record in page.records {
                let key = ObjectKey::of(&record);
                if equivalent(self.get(key), Some(&record)) {
                    delta.changes.remove(&key);
                } else {
                    delta.changes.insert(key, Some(record));
                }
            }
        }
        delta.indexes.insert(kind, Some(index));
        Ok(())
    }
}

fn contains(index: &TypeIndex, range: &PageRange) -> bool {
    index
        .ranges
        .binary_search_by_key(&range.first, |r| r.first)
        .is_ok_and(|i| index.ranges[i] == *range)
}

const fn bounds(kind: Kind, range: &PageRange) -> std::ops::RangeInclusive<ObjectKey> {
    ObjectKey {
        kind,
        digest: range.first,
    }..=ObjectKey {
        kind,
        digest: range.last,
    }
}

fn fetch(
    store: &dyn VersionStore,
    snapshot: &Snapshot,
    reference: &PageRef,
) -> StoreResult<Vec<u8>> {
    match store.page(reference) {
        Err(StoreError::Missing) => match store.head(Some(&snapshot.token))? {
            Some(_) => Err(StoreError::Changed),
            None => Err(ProtocolError::Reference.into()),
        },
        other => other,
    }
}

fn verify_progress(before: &Head, after: &Head) -> StoreResult<()> {
    after.validate()?;
    if before.library_id != after.library_id || before.generation != after.generation {
        return Err(StoreError::Incompatible);
    }
    if after.version == before.version && after == before {
        return Ok(());
    }
    if after.version <= before.version
        || after.publish_id == before.publish_id
        || (before.initial_publish.complete && before.initial_publish != after.initial_publish)
        || before.initial_publish.writer_id != after.initial_publish.writer_id
        || after.initial_publish.scope_version < before.initial_publish.scope_version
        || after.initial_publish.confirmed_batches < before.initial_publish.confirmed_batches
    {
        return Err(ProtocolError::Transition.into());
    }
    if after.version - before.version == 1 {
        before.validate_successor(after)?;
    }
    let observed = before.version;
    for prior in &before.receipts {
        let receipt = after
            .receipts
            .iter()
            .find(|r| r.writer_id == prior.writer_id)
            .ok_or(ProtocolError::Transition)?;
        if receipt != prior
            && (receipt.batch_id <= prior.batch_id || receipt.result_version <= observed)
        {
            return Err(ProtocolError::Transition.into());
        }
    }
    Ok(())
}

// RelativeMediaPath equality intentionally folds case for local lookup. The
// shared logical spelling is data and must survive case-only renames.
fn equivalent(old: Option<&Record>, new: Option<&Record>) -> bool {
    old == new
        && match (old, new) {
            (Some(Record::Song { path: a, .. }), Some(Record::Song { path: b, .. })) => {
                a.normalized() == b.normalized()
            }
            _ => true,
        }
}
