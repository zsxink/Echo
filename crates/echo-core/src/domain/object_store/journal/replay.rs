//! Recover retained evidence independently from permission to use the writer.
use super::{invalid, update, Body, Fact, Recovery, Scope, Seal, WriterState};
use crate::domain::library::durability::{DurableStateChange, LibraryReplay, StateKind};
use crate::error::Error;
use std::collections::BTreeMap;

impl Recovery {
    /// # Errors
    /// Rejects any state recovery that would lose an outstanding operation,
    /// mix scopes or invent missing terminal evidence.
    pub fn read<'a>(
        scope: Scope,
        states: impl IntoIterator<Item = &'a DurableStateChange>,
    ) -> Result<Option<Self>, Error> {
        let (active, retained) = Self::retained(scope, states)?;
        Ok(retained.filter(|_| active == Some(scope)))
    }

    /// The active binding and the requested writer's retained evidence are
    /// independent. Detach changes only the binding, never the writer's seal.
    pub(crate) fn retained<'a>(
        scope: Scope,
        states: impl IntoIterator<Item = &'a DurableStateChange>,
    ) -> Result<(Option<Scope>, Option<Self>), Error> {
        let mut seen = false;
        let mut active = None;
        let mut predecessors = BTreeMap::new();
        let mut seal = None;
        let mut frozen = None;
        let mut pending = BTreeMap::new();
        let mut ranges = BTreeMap::new();
        let mut candidates = BTreeMap::new();
        let mut artist_edits = BTreeMap::new();
        let mut playlists = BTreeMap::new();
        let mut deletions = BTreeMap::new();
        let mut baselines = BTreeMap::new();
        let mut frontier = None;
        let mut initial = None;
        for change in states
            .into_iter()
            .filter(|s| s.kind == StateKind::ObjectStore)
        {
            // The directory already verified these typed facts. The catalog
            // reconstructs them once on cold open, not on every writer save.
            if matches!(
                super::fact_name(&change.payload).as_deref(),
                Some("anchor" | "confirmed")
            ) {
                continue;
            }
            let fact = Fact::decode(change)?;
            if let Body::Binding { enabled } = fact.body {
                active = enabled.then_some(fact.scope);
            }
            if fact.scope != scope || matches!(fact.body, Body::Identity { .. }) {
                continue;
            }
            seen = true;
            match fact.body {
                Body::Binding { .. }
                | Body::Identity { .. }
                | Body::Anchor { .. }
                | Body::Confirmed { .. } => (),
                Body::InitialScope { scope } => initial = Some(*scope),
                Body::Predecessor {
                    writer,
                    disposition,
                } => {
                    predecessors.insert(writer, disposition);
                }
                Body::Writer { seal: s } => seal = Some(*s),
                Body::Frozen { batch } => frozen = batch.map(|b| *b),
                Body::Progress { frontier: f } => frontier = Some(f),
                Body::Range {
                    kind,
                    first,
                    applied,
                } => update(&mut ranges, (kind, first), applied.map(|v| *v)),
                Body::Pending { key, work } => update(&mut pending, key, work.map(|v| *v)),
                Body::Candidate { key, operation } => update(&mut candidates, key, operation),
                Body::ArtistEdit { key, value } => {
                    update(&mut artist_edits, key, value.map(|v| *v));
                }
                Body::PlaylistView { playlist, value } => {
                    update(&mut playlists, playlist, value.map(|v| *v));
                }
                Body::Deletion { key, value } => update(&mut deletions, key, value.map(|v| *v)),
                Body::Baseline { key, previous } => {
                    update(&mut baselines, key, previous.map(|v| *v));
                }
            }
        }
        if !seen {
            return Ok((active, None));
        }
        let frontier = frontier.ok_or_else(invalid)?;
        let seal = seal.ok_or_else(invalid)?;
        let writer = WriterState::restore(seal.cursor, pending.into_values().collect(), frozen)
            .map_err(|_| invalid())?;
        if Seal::new(&writer, &predecessors)? != seal
            || ranges.values().any(|a| a.version > frontier.observed)
            || baselines.keys().any(|k| !candidates.contains_key(k))
        {
            return Err(invalid());
        }
        Ok((
            active,
            Some(Self {
                scope,
                writer,
                predecessors,
                frontier,
                ranges,
                candidates,
                artist_edits,
                playlists,
                deletions,
                baselines,
                initial,
            }),
        ))
    }
}

/// Enforce the same activation rule when callers submit a raw `LibraryBatch`.
/// A dormant writer can only be reactivated by switching the binding bit.
pub fn validate_binding(
    root: crate::LibraryRootId,
    replay: &LibraryReplay,
    state: &[DurableStateChange],
) -> Result<(), Error> {
    super::super::identity::validate_extension(root, replay, state)?;
    let mut binding = None;
    for candidate in state.iter().filter(|s| s.kind == StateKind::ObjectStore) {
        if super::fact_name(&candidate.payload).as_deref() == Some("binding") {
            binding = Some(candidate);
            break;
        }
    }
    let Some(binding) = binding else {
        return Ok(());
    };
    let fact = Fact::decode(binding)?;
    let (active, retained) = Recovery::retained(fact.scope, replay.states())?;
    let enabling = matches!(fact.body, Body::Binding { enabled: true });
    if !enabling && active != Some(fact.scope) || enabling && active.is_some() && retained.is_some()
    {
        return Err(invalid());
    }
    if retained.is_some()
        && state
            .iter()
            .any(|s| s.kind == StateKind::ObjectStore && s.id != binding.id)
    {
        return Err(invalid());
    }
    if retained.is_none() {
        // An initial binding must include a complete, self-consistent writer.
        let next = Recovery::read(fact.scope, state)?.ok_or_else(invalid)?;
        if active.is_some_and(|previous| {
            previous.local != fact.scope.local
                || previous.shared != fact.scope.shared
                || previous.generation != fact.scope.generation
                || !next.predecessors.contains_key(&previous.writer)
        }) {
            return Err(invalid());
        }
        // Suspending before rejoining must not silently orphan pending work.
        for raw in replay.states().filter(|s| s.kind == StateKind::ObjectStore) {
            if super::fact_name(&raw.payload).as_deref() != Some("writer") {
                continue;
            }
            let prior = Fact::decode(raw)?.scope;
            if prior.shared == next.scope.shared
                && prior.generation == next.scope.generation
                && prior.local == next.scope.local
                && !next.predecessors.contains_key(&prior.writer)
            {
                let (_, old) = Recovery::retained(prior, replay.states())?;
                let old = old.ok_or_else(invalid)?;
                if !old.writer.pending().is_empty()
                    || !old.candidates.is_empty()
                    || !old.artist_edits.is_empty()
                    || !old.deletions.is_empty()
                    || !old.predecessors.is_empty()
                    || old.playlists.values().any(|p| p.waiting.is_some())
                {
                    return Err(invalid());
                }
            }
        }
    }
    Ok(())
}
