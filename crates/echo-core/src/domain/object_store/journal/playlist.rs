//! Non-visible playlist evidence. Shared order and writer IDs remain in the
//! independently keyed confirmed records, even when a member has no SQL row.
use crate::domain::library::{PlaylistItemRecord, PlaylistRecord};
use crate::domain::text::validate_playlist_name;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaylistView {
    /// A received definition that cannot own the local unique name yet.
    pub waiting: Option<PlaylistRecord>,
    /// Prepared local references held with a colliding definition.
    pub deferred: BTreeMap<Uuid, PlaylistItemRecord>,
    /// All observed non-winning additions still have portable after-images.
    pub hidden: BTreeSet<Uuid>,
}

impl PlaylistView {
    pub(crate) fn valid(&self, playlist: Uuid) -> bool {
        !playlist.is_nil()
            && self.hidden.iter().all(|id| !id.is_nil())
            && self.waiting.as_ref().is_none_or(|p| {
                p.playlist_uuid == playlist
                    && validate_playlist_name(&p.display_name).is_ok()
                    && p.cover_asset.as_ref().is_none_or(|a| a.validate().is_ok())
            })
            && (self.waiting.is_some() || self.deferred.is_empty())
            && self.deferred.iter().all(|(id, m)| {
                !id.is_nil()
                    && *id == m.item_uuid
                    && m.playlist_uuid == playlist
                    && !m.song_uuid.is_nil()
            })
    }
}
