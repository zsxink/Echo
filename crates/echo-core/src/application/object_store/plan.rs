//! Copy-on-write of just the touched ranges. All edits in the same old range
//! are coalesced before splitting it into sibling pages.
use super::{bounds, Catalog, Delta, ObjectKey};
use crate::application::ports::object_store::{
    Condition, Snapshot, StoreError, StoreResult, VersionStore,
};
use crate::domain::object_store::{
    Changes, DataPage, Digest, Document, Head, IndexRef, Kind, Mode, PageRange, PageRef,
    ProtocolError, Record, TypeIndex, FORMAT_VERSION, MAX_PAGE_BYTES, TARGET_PAGE_BYTES,
};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub enum Change {
    Put(Box<Record>),
    Remove(ObjectKey),
}

impl From<Record> for Change {
    fn from(record: Record) -> Self {
        Self::Put(Box::new(record))
    }
}

/// All referenced pages are already immutable. A caller may now freeze the
/// business batch and this exact request in a directory transaction.
pub struct Prepared {
    base: Snapshot,
    candidate: Head,
    pub(super) delta: Delta,
    retired: Vec<PageRef>,
}

impl Prepared {
    #[must_use]
    pub const fn candidate(&self) -> &Head {
        &self.candidate
    }

    #[must_use]
    pub const fn base(&self) -> &Snapshot {
        &self.base
    }

    /// Candidates for future inventory only, never evidence of safe deletion.
    #[must_use]
    pub fn retired(&self) -> &[PageRef] {
        &self.retired
    }

    /// Atomically expose the candidate. The local mirror advances only after
    /// an affirmative response. On an unknown result, reconcile the receipt.
    ///
    /// # Errors
    /// Propagates conflicts and unknown outcomes without any fallback write.
    pub fn publish(self, catalog: &mut Catalog, store: &dyn VersionStore) -> StoreResult<()> {
        if catalog.snapshot != self.base {
            return Err(StoreError::Changed);
        }
        let token = store.publish(Condition::Match(&self.base.token), &self.candidate)?;
        catalog.install(self.delta);
        catalog.snapshot = Snapshot {
            token,
            head: self.candidate,
        };
        Ok(())
    }
}

impl Catalog {
    /// Stage immutable pages for a successor obtained from `Head::next`.
    /// Set receipt/progress or maintenance metadata before calling. Only this
    /// planner may change the successor's indexes.
    ///
    /// # Errors
    /// Rejects duplicate edits, dangling dependencies, capacity overflow or a
    /// broken root transition. Already uploaded pages remain invisible.
    pub fn prepare(
        &self,
        store: &dyn VersionStore,
        next: Head,
        changes: impl IntoIterator<Item = Change>,
    ) -> StoreResult<Prepared> {
        self.prepare_with_target(store, next, changes, TARGET_PAGE_BYTES)
    }

    /// Use one of the protocol's bounded page targets for cost comparisons.
    ///
    /// # Errors
    /// Same as [`Self::prepare`], also rejects unsupported target sizes.
    pub fn prepare_with_target(
        &self,
        store: &dyn VersionStore,
        next: Head,
        changes: impl IntoIterator<Item = Change>,
        target: usize,
    ) -> StoreResult<Prepared> {
        let base = &self.snapshot.head;
        if next.indexes != base.indexes
            || !(32 * 1024..=MAX_PAGE_BYTES).contains(&target)
            || !target.is_power_of_two()
        {
            return Err(StoreError::Invalid);
        }
        base.validate_successor(&next)?;
        let edits = self.normalize(&next, changes)?;
        self.graph.validate(&next, &edits)?;
        let mut plan = Prepared {
            base: self.snapshot.clone(),
            candidate: next,
            delta: Delta {
                changes: edits,
                ..Delta::default()
            },
            retired: vec![],
        };
        let kinds: BTreeSet<_> = plan.delta.changes.keys().map(|key| key.kind).collect();
        for kind in kinds {
            let index = self.rewrite(store, &mut plan, kind, target)?;
            let old = plan.candidate.indexes.iter().position(|r| r.kind == kind);
            if let Some(i) = old {
                plan.retired.push(plan.candidate.indexes[i].page.clone());
            }
            if let Some(index) = &index {
                let bytes = index.encode()?;
                let page = stage(store, plan.candidate.publish_id, &bytes)?;
                let reference = IndexRef { kind, page };
                if let Some(i) = old {
                    plan.candidate.indexes[i] = reference;
                } else {
                    plan.candidate.indexes.push(reference);
                }
            } else if let Some(i) = old {
                plan.candidate.indexes.remove(i);
            }
            plan.delta.indexes.insert(kind, index);
        }
        base.validate_successor(&plan.candidate)?;
        plan.candidate.encode()?;
        Ok(plan)
    }

    fn normalize(
        &self,
        next: &Head,
        changes: impl IntoIterator<Item = Change>,
    ) -> StoreResult<Changes> {
        let mut edits = Changes::new();
        for change in changes {
            let (key, value) = match change {
                Change::Put(record) => {
                    record.validate()?;
                    (ObjectKey::of(&record), Some(*record))
                }
                Change::Remove(key) => (key, None),
            };
            if let Some(Record::Resource { resource }) = &value {
                let previous = self.get(key);
                if let Some(Record::Resource { resource: old }) = previous {
                    if resource.byte_len != old.byte_len
                        || resource.kind != old.kind
                        || resource.mime != old.mime
                        || (resource.resource_space_id != old.resource_space_id
                            && (self.snapshot.head.mode != Mode::Maintenance
                                || resource.resource_space_id != next.resource_space_id))
                    {
                        return Err(ProtocolError::Reference.into());
                    }
                } else if resource.resource_space_id != next.resource_space_id
                    || self.snapshot.head.mode == Mode::Maintenance
                {
                    return Err(ProtocolError::Reference.into());
                }
            }
            if edits.insert(key, value).is_some() {
                return Err(ProtocolError::Identity.into());
            }
        }
        edits.retain(|key, value| !super::equivalent(self.get(*key), value.as_ref()));
        Ok(edits)
    }

    fn rewrite(
        &self,
        store: &dyn VersionStore,
        plan: &mut Prepared,
        kind: Kind,
        target: usize,
    ) -> StoreResult<Option<TypeIndex>> {
        let ranges = self
            .index(kind)
            .map_or(&[][..], |index| index.ranges.as_slice());
        let mut groups: BTreeMap<(u8, Option<usize>), Vec<ObjectKey>> = BTreeMap::new();
        for &key in plan.delta.changes.keys().filter(|key| key.kind == kind) {
            let slot = key.digest.slot();
            let i = ranges.partition_point(|r| r.first <= key.digest);
            let page = i
                .checked_sub(1)
                .filter(|&n| ranges[n].first.slot() == slot)
                .or_else(|| ranges.get(i).filter(|r| r.first.slot() == slot).map(|_| i));
            groups.entry((slot, page)).or_default().push(key);
        }
        let mut out = Vec::new();
        for (i, range) in ranges.iter().enumerate() {
            if groups.contains_key(&(range.first.slot(), Some(i))) {
                plan.retired.push(range.page.clone());
            } else {
                out.push(range.clone());
            }
        }
        for ((slot, previous), keys) in groups {
            let mut records = BTreeMap::new();
            if let Some(i) = previous {
                records.extend(
                    self.graph
                        .records
                        .range(bounds(kind, &ranges[i]))
                        .map(|(k, v)| (k.digest, v)),
                );
            }
            for key in keys {
                if let Some(value) = &plan.delta.changes[&key] {
                    records.insert(key.digest, value);
                } else {
                    records.remove(&key.digest);
                }
            }
            let pages = PageWriter {
                store,
                publish_id: plan.candidate.publish_id,
                kind,
                slot,
                target,
            };
            pages.split(records, &mut out)?;
        }
        out.sort_unstable_by_key(|r| r.first);
        Ok((!out.is_empty()).then_some(TypeIndex {
            format_version: FORMAT_VERSION,
            kind,
            ranges: out,
        }))
    }
}

struct PageWriter<'a> {
    store: &'a dyn VersionStore,
    publish_id: Uuid,
    kind: Kind,
    slot: u8,
    target: usize,
}

impl PageWriter<'_> {
    fn split(
        &self,
        records: BTreeMap<Digest, &Record>,
        out: &mut Vec<PageRange>,
    ) -> StoreResult<()> {
        let mut page = DataPage {
            format_version: FORMAT_VERSION,
            kind: self.kind,
            slot: self.slot,
            records: vec![],
        };
        let overhead = serde_json::to_vec(&page)
            .map_err(|_| ProtocolError::Encoding)?
            .len();
        let mut used = overhead;
        for record in records.into_values() {
            let size = serde_json::to_vec(record)
                .map_err(|_| ProtocolError::Encoding)?
                .len();
            if used + size + usize::from(!page.records.is_empty()) > self.target {
                self.finish(&page, out)?;
                page.records.clear();
                used = overhead;
            }
            used += size + usize::from(!page.records.is_empty());
            page.records.push(record.clone());
        }
        if !page.records.is_empty() {
            self.finish(&page, out)?;
        }
        Ok(())
    }

    fn finish(&self, page: &DataPage, out: &mut Vec<PageRange>) -> StoreResult<()> {
        let bytes = page.encode()?;
        out.push(PageRange {
            first: page.records.first().ok_or(ProtocolError::Record)?.key(),
            last: page.records.last().ok_or(ProtocolError::Record)?.key(),
            page: stage(self.store, self.publish_id, &bytes)?,
        });
        Ok(())
    }
}

fn stage(store: &dyn VersionStore, publish_id: Uuid, bytes: &[u8]) -> StoreResult<PageRef> {
    let reference = PageRef::new(publish_id, Uuid::new_v4(), bytes);
    match store.create_page(&reference, bytes) {
        Ok(()) => (),
        Err(StoreError::Unknown | StoreError::Changed) if store.page(&reference)? == bytes => (),
        Err(e) => return Err(e),
    }
    Ok(reference)
}
