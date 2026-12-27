//! Local artwork is a typed directory state, not a portable song record.
//! Retain the exact selection with its writer even if a different binding
//! subsequently changes the same local preference.
use super::{Body, Digest, Fact, Scope};
use crate::domain::library::durability::{
    ArtistCoverState, DurableStateChange, LibraryBatch, LibraryReplay, StateKind,
};
use crate::domain::object_store::{Cover, Record};
use crate::error::Error;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtistEdit {
    pub operation: Uuid,
    pub artwork: ArtistCoverState,
}

impl ArtistEdit {
    pub(crate) fn record(&self, library_id: Uuid) -> Result<Record, Error> {
        let cover = match &self.artwork.asset {
            Some(asset) => Cover::Set {
                image: asset.content_hash.parse().map_err(|_| super::invalid())?,
            },
            None => Cover::Clear {},
        };
        Ok(Record::ArtistCover {
            library_id,
            artist_key: self.artwork.artist_key.clone(),
            cover,
        })
    }

    pub(super) fn valid(&self, scope: Scope, key: Digest) -> bool {
        !self.operation.is_nil()
            && self.artwork.library_id == scope.local
            && self.artwork.clone().into_change().is_ok()
            && self.record(scope.shared).is_ok_and(|r| r.key() == key)
    }

    pub(super) fn capture(
        scope: Scope,
        operation: Uuid,
        change: &DurableStateChange,
    ) -> Result<DurableStateChange, Error> {
        let edit = Self {
            operation,
            artwork: ArtistCoverState::from_change(change)?,
        };
        Fact::change(
            scope,
            Body::ArtistEdit {
                key: edit.record(scope.shared)?.key(),
                value: Some(Box::new(edit)),
            },
        )
    }

    /// Only a directory's first binding inherits unscoped user preferences.
    /// A later target must never receive another shared library's selections.
    pub(crate) fn initial(
        scope: Scope,
        replay: &LibraryReplay,
        batch: &mut LibraryBatch,
    ) -> Result<(), Error> {
        let has_writer = replay
            .states()
            .filter(|s| s.kind == StateKind::ObjectStore)
            .any(|s| super::fact_name(&s.payload).as_deref() == Some("writer"));
        if has_writer {
            return Ok(());
        }
        let latest: BTreeMap<_, _> = replay
            .states()
            .filter(|s| s.kind == StateKind::ArtistCover)
            .map(|s| (s.id, s))
            .collect();
        for state in latest.into_values() {
            batch
                .state
                .push(Self::capture(scope, batch.operation_id, state)?);
        }
        Ok(())
    }
}
