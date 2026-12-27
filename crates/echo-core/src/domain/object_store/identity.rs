//! Local song references have no implicit equality with a shared UUID.
//! A directory can keep independent histories for multiple bindings.
use super::journal::{Body, Fact, Scope};
use super::{Digest, Kind, Record};
use crate::domain::library::durability::{DurableStateChange, LibraryReplay, StateKind};
use crate::error::Error;
use crate::LibraryRootId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Complete trusted evidence, never derived from paths, tags or etags.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Audio {
    pub digest: Digest,
    pub byte_len: u64,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Proposed,
    Confirmed,
    Retired,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    UniqueAudio,
    UserChoice,
    LocalCreation,
    SharedRestore,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    pub local: Uuid,
    pub shared: Uuid,
    pub audio: Audio,
    pub basis: Basis,
    pub status: Status,
    pub version: u64,
    pub publish_id: Uuid,
}

impl Mapping {
    pub(super) const fn valid(&self) -> bool {
        !self.local.is_nil()
            && !self.shared.is_nil()
            && self.audio.byte_len > 0
            && self.version > 0
            && !self.publish_id.is_nil()
            && (!matches!(self.status, Status::Proposed)
                || matches!(self.basis, Basis::LocalCreation))
    }

    fn follows(self, old: Self) -> bool {
        self == old
            || (old.local == self.local
                && old.shared == self.shared
                && old.audio == self.audio
                && old.basis == self.basis
                && old.version <= self.version
                && (old.version < self.version || old.publish_id == self.publish_id)
                && matches!(
                    (old.status, self.status),
                    (Status::Proposed, Status::Confirmed | Status::Retired)
                        | (Status::Confirmed, Status::Retired)
                ))
            // A provisional local creation is not a confirmed shared identity.
            // Before it is published, a unique published match may replace it.
            || (old.local == self.local
                && old.audio == self.audio
                && old.status == Status::Proposed
                && old.basis == Basis::LocalCreation
                && self.status == Status::Confirmed
                && self.basis == Basis::UniqueAudio
                && old.version <= self.version
                && (old.version < self.version || old.publish_id == self.publish_id))
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Direction {
    Inbound,
    Outbound,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct IdentityMap {
    root: LibraryRootId,
    scope: Scope,
    local: BTreeMap<Uuid, Mapping>,
    shared: BTreeMap<Uuid, Uuid>,
}

pub(crate) fn conflict() -> Error {
    Error::conflict("object store identity needs review")
}

/// Whether a state carries an object-store identity mapping fact.
fn identity_fact(state: &DurableStateChange) -> bool {
    state.kind == StateKind::ObjectStore
        && super::journal::fact_name(&state.payload).as_deref() == Some("identity")
}

impl IdentityMap {
    /// Replay only after checking which binding is live. The directory's
    /// mapping survives a writer replacement within a reconciled generation.
    pub(crate) fn read<'a>(
        root: LibraryRootId,
        scope: Scope,
        states: impl IntoIterator<Item = &'a DurableStateChange>,
    ) -> Result<Option<Self>, Error> {
        let mut map = Self {
            root,
            scope,
            local: BTreeMap::new(),
            shared: BTreeMap::new(),
        };
        let mut active = None;
        for state in states
            .into_iter()
            .filter(|s| s.kind == StateKind::ObjectStore)
        {
            let name = super::journal::fact_name(&state.payload);
            if name.as_deref() == Some("identity") {
                let fact = Fact::decode(state)?;
                if fact.scope.local == scope.local
                    && fact.scope.shared == scope.shared
                    && fact.scope.generation == scope.generation
                {
                    let Body::Identity { mapping } = fact.body else {
                        return Err(conflict());
                    };
                    map.add(mapping)?;
                }
            } else if name.as_deref() == Some("binding") {
                let fact = Fact::decode(state)?;
                active = matches!(fact.body, Body::Binding { enabled: true }).then_some(fact.scope);
            }
        }
        Ok((active == Some(scope)).then_some(map))
    }

    pub(crate) fn accepts(&self, version: u64, publish_id: Uuid) -> bool {
        self.local
            .values()
            .all(|m| m.version < version || (m.version == version && m.publish_id == publish_id))
    }

    pub(crate) fn add(&mut self, link: Mapping) -> Result<(), Error> {
        if !link.valid() {
            return Err(conflict());
        }
        if let Some(old) = self.local.get(&link.local) {
            if !link.follows(*old) {
                return Err(conflict());
            }
            if old.shared != link.shared && self.shared.get(&old.shared) == Some(&link.local) {
                self.shared.remove(&old.shared);
            }
        }
        if self
            .shared
            .get(&link.shared)
            .is_some_and(|old| *old != link.local)
        {
            return Err(conflict());
        }
        self.local.insert(link.local, link);
        self.shared.insert(link.shared, link.local);
        Ok(())
    }
    #[must_use]
    pub const fn scope(&self) -> Scope {
        self.scope
    }
    #[must_use]
    pub const fn root(&self) -> LibraryRootId {
        self.root
    }
    #[must_use]
    pub fn by_local(&self, id: Uuid) -> Option<&Mapping> {
        self.local.get(&id)
    }
    #[must_use]
    pub fn by_shared(&self, id: Uuid) -> Option<&Mapping> {
        self.shared.get(&id).and_then(|l| self.by_local(*l))
    }

    /// Resolve only confirmed references. The unchanged input remains available
    /// for a caller to retain as an unresolved dependency.
    ///
    /// # Errors
    /// Missing, tentative or terminated identities cannot be converted.
    pub fn translate(&self, direction: Direction, record: &Record) -> Result<Record, Error> {
        let resolve = |id: Uuid| {
            let mapping = match direction {
                Direction::Outbound => self.by_local(id),
                Direction::Inbound => self.by_shared(id),
            }
            .filter(|m| m.status == Status::Confirmed)
            .ok_or_else(conflict)?;
            Ok::<_, Error>(match direction {
                Direction::Inbound => mapping.local,
                Direction::Outbound => mapping.shared,
            })
        };
        let mut result = record.clone();
        match &mut result {
            Record::Song { song_id, .. }
            | Record::Favorite { song_id, .. }
            | Record::Overlay { song_id, .. }
            | Record::Statistics { song_id, .. }
            | Record::Member { song_id, .. }
            | Record::Tombstone {
                target: Kind::Song | Kind::Favorite | Kind::Overlay | Kind::Statistics,
                object_id: song_id,
                ..
            } => *song_id = resolve(*song_id)?,
            Record::Resource { resource } => {
                for id in &mut resource.songs {
                    *id = resolve(*id)?;
                }
                resource.songs.sort_unstable();
            }
            Record::ArtistCover {
                library_id,
                artist_key,
                ..
            } => {
                crate::domain::library::durability::ArtistCoverState::validate_artist_key(
                    artist_key,
                )?;
                let local = self.scope.local.as_uuid();
                let shared = self.scope.shared;
                let (from, to) = match direction {
                    Direction::Outbound => (local, shared),
                    Direction::Inbound => (shared, local),
                };
                if *library_id != from {
                    return Err(conflict());
                }
                *library_id = to;
            }
            _ => (),
        }
        Ok(result)
    }
}

/// A direct directory batch must obey the same uniqueness and lifecycle
/// constraints as a confirmed preview, including after journal compaction.
pub(crate) fn validate_extension(
    root: LibraryRootId,
    replay: &LibraryReplay,
    state: &[DurableStateChange],
) -> Result<(), Error> {
    let mut identities: Vec<&DurableStateChange> = Vec::new();
    for change in state {
        if identity_fact(change) {
            identities.push(change);
        }
    }
    let Some(first) = identities.first().copied() else {
        return Ok(());
    };
    let scope = Fact::decode(first)?.scope;
    let mut map = IdentityMap::read(root, scope, replay.states())?.ok_or_else(conflict)?;
    for change in identities {
        let fact = Fact::decode(change)?;
        if fact.scope != scope {
            return Err(conflict());
        }
        let Body::Identity { mapping } = fact.body else {
            return Err(conflict());
        };
        map.add(mapping)?;
    }
    Ok(())
}
