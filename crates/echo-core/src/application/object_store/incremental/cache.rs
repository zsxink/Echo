//! Cold open reconstitutes only confirmed values, never a remote page from
//! the previous root. After an interrupted apply some indexes are incomplete.
use super::{Error, Result};
use crate::application::object_store::{bounds, Catalog, Delta};
use crate::application::ports::object_store::{Snapshot, VersionStore};
use crate::domain::library::durability::{LibraryReplay, StateKind};
use crate::domain::object_store::journal::{Body, Fact, Recovery};
use crate::domain::object_store::{
    Changes, DataPage, Digest, Document, Graph, Kind, ProtocolError, TypeIndex, FORMAT_VERSION,
};
use std::collections::BTreeMap;

#[derive(Default)]
struct Cache {
    snapshot: Option<Snapshot>,
    values: Changes,
}

impl Cache {
    fn load(replay: &LibraryReplay, state: &Recovery) -> Result<Self> {
        let mut cache = Self::default();
        for raw in replay.states().filter(|s| {
            s.kind == StateKind::ObjectStore
                && matches!(
                    crate::domain::object_store::journal::fact_name(&s.payload).as_deref(),
                    Some("anchor" | "confirmed")
                )
        }) {
            let fact = Fact::decode(raw)?;
            if fact.scope != state.scope {
                continue;
            }
            match fact.body {
                Body::Anchor { head, token } => {
                    cache.snapshot = Some(Snapshot { head: *head, token });
                }
                Body::Confirmed { key, value } => {
                    if let Some(v) = value {
                        cache.values.insert(key, Some(*v));
                    } else {
                        cache.values.remove(&key);
                    }
                }
                _ => (),
            }
        }
        Ok(cache)
    }

    fn restore(self, snapshot: Snapshot, state: &Recovery) -> Result<(Catalog, Vec<Kind>)> {
        let mut graph = Graph::default();
        graph.apply(self.values);
        let mut indexes = BTreeMap::new();
        let mut covered = 0;
        for (&(kind, _), applied) in &state.ranges {
            let range = &applied.range;
            let records: Vec<_> = graph
                .records
                .range(bounds(kind, range))
                .map(|(_, r)| r.clone())
                .collect();
            covered += records.len();
            let page = DataPage {
                format_version: FORMAT_VERSION,
                kind,
                slot: range.first.slot(),
                records,
            };
            let bytes = page.encode()?;
            if range.page.digest != Digest::of(&bytes)
                || range.page.byte_len != bytes.len()
                || page
                    .records
                    .first()
                    .map(crate::domain::object_store::Record::key)
                    != Some(range.first)
                || page
                    .records
                    .last()
                    .map(crate::domain::object_store::Record::key)
                    != Some(range.last)
            {
                return Err(ProtocolError::Reference.into());
            }
            indexes
                .entry(kind)
                .or_insert_with(|| TypeIndex {
                    format_version: FORMAT_VERSION,
                    kind,
                    ranges: vec![],
                })
                .ranges
                .push(range.clone());
        }
        if covered != graph.records.len() {
            return Err(ProtocolError::Reference.into());
        }
        for index in indexes.values() {
            index.validate()?;
        }
        let mut incomplete = vec![];
        for reference in &snapshot.head.indexes {
            let encoded = indexes
                .get(&reference.kind)
                .map(Document::encode)
                .transpose()?;
            if encoded.is_none_or(|bytes| {
                bytes.len() != reference.page.byte_len
                    || Digest::of(&bytes) != reference.page.digest
            }) {
                incomplete.push(reference.kind);
            }
        }
        if state.frontier.complete == Some(snapshot.head.version)
            && (!incomplete.is_empty() || indexes.len() != snapshot.head.indexes.len())
        {
            return Err(ProtocolError::Reference.into());
        }
        Ok((
            Catalog {
                snapshot,
                indexes,
                graph,
            },
            incomplete,
        ))
    }
}

pub(super) fn read(
    store: &dyn VersionStore,
    replay: &LibraryReplay,
    state: &Recovery,
) -> Result<(Catalog, Snapshot, Delta, bool)> {
    let mut cache = Cache::load(replay, state)?;
    let old = cache.snapshot.take();
    let latest = match store.head(old.as_ref().map(|s| s.token.as_str()))? {
        Some(snapshot) => snapshot,
        None => old.clone().ok_or(ProtocolError::Reference)?,
    };
    let head = &latest.head;
    state.writer.inspect(head)?;
    if head.version < state.frontier.observed
        || (head.version == state.frontier.observed
            && Some(Digest::of(&head.encode()?)) != state.frontier.observed_digest)
    {
        return Err(ProtocolError::Transition.into());
    }
    let changed = old.as_ref() != Some(&latest);
    let restored = match old {
        Some(anchor)
            if anchor.head.version == state.frontier.observed
                && Some(Digest::of(&anchor.head.encode()?)) == state.frontier.observed_digest =>
        {
            cache.restore(anchor, state)
        }
        None if state.frontier.observed == 0
            && state.ranges.is_empty()
            && cache.values.is_empty() =>
        {
            let missing = head.indexes.iter().map(|i| i.kind).collect();
            Ok((
                Catalog {
                    snapshot: latest.clone(),
                    indexes: BTreeMap::new(),
                    graph: Graph::default(),
                },
                missing,
            ))
        }
        _ => Err(ProtocolError::Reference.into()),
    };
    let Ok((catalog, incomplete)) = restored else {
        // Return the complete verified current tree to the reconciliation
        // caller. An unrecoverable baseline never implies a remote deletion.
        return Err(Error::Review(Box::new(super::Review(Catalog::read(
            store, latest,
        )?))));
    };
    let delta = catalog.difference(store, &latest, &incomplete)?;
    Ok((catalog, latest, delta, changed))
}
