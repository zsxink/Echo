//! Release changed slots before retrying any after-image. This runs inside
//! the same projection transaction as the directory watermark.
use super::{reason, state_key, storage, Reason};
use crate::domain::ids::PlaylistItemId;
use crate::domain::library::durability::{DurableStateChange, StateKind};
use crate::domain::library::{PortableRecord, PortableRecordEnvelope};
use crate::domain::object_store::journal::{Body, Fact};
use crate::domain::sync::ObjectKey;
use crate::{error::Error, LibraryRootId};
use rusqlite::{params, Connection, OptionalExtension};

pub(super) fn prepare(
    c: &Connection,
    root: LibraryRootId,
    records: &[PortableRecordEnvelope],
    states: &[DurableStateChange],
) -> Result<(), Error> {
    let mut affected = false;
    for state in states.iter().filter(|s| s.kind == StateKind::ObjectStore) {
        let payload = state.payload.try_value()?;
        let body = &payload["body"];
        if body["fact"] == "confirmed" && body["key"]["kind"] == "member" {
            affected = true;
        }
        if body["fact"] != "playlist_view" {
            continue;
        }
        affected = true;
        let Body::PlaylistView { playlist, value } = Fact::decode(state)?.body else {
            return Err(Error::conflict("invalid playlist projection"));
        };
        let hidden = value.unwrap_or_default().hidden;
        let old: Option<String> = c.query_row(
            "SELECT envelope_json FROM library_recovery_records WHERE library_root_uuid=?1 AND object_key=?2",
            params![root.to_string(),state_key(state)?], |r| r.get(0),
        ).optional().map_err(storage)?;
        let key = |id| {
            serde_json::to_string(&ObjectKey::PlaylistItem(PlaylistItemId::from_uuid(id)))
                .map_err(storage)
        };
        if let Some(json) = old {
            let prior = serde_json::from_str(&json).map_err(storage)?;
            if let Body::PlaylistView {
                value: Some(before),
                ..
            } = Fact::decode(&prior)?.body
            {
                for id in before.hidden.difference(&hidden) {
                    reason(c, root, &key(*id)?, Some(Reason::MissingSyncDependency))?;
                }
            }
        }
        for id in hidden {
            c.execute("DELETE FROM playlist_songs WHERE member_uuid=?1 AND playlist_uuid=?2 AND EXISTS(SELECT 1 FROM playlists WHERE uuid=?2 AND library_root_uuid=?3)",
                params![id.to_string(),playlist.to_string(),root.to_string()]).map_err(storage)?;
            reason(c, root, &key(id)?, None)?;
        }
    }
    if !affected {
        return Ok(());
    }
    // A moving row can target a slot still occupied by another moving row.
    // Park only those identities whose position changes, above every final
    // position, so no intermediate UPDATE hits the unique constraint.
    let mut ends = std::collections::BTreeMap::new();
    for envelope in records {
        if let PortableRecord::PlaylistItem(item) = envelope.record() {
            let end = ends.entry(item.playlist_uuid).or_insert(0);
            *end = (*end).max(item.position);
        }
    }
    for envelope in records {
        if let PortableRecord::PlaylistItem(item) = envelope.record() {
            c.execute("UPDATE playlist_songs SET position=1+MAX(?1,(SELECT MAX(position) FROM playlist_songs WHERE playlist_uuid=?2))
                WHERE playlist_uuid=?2 AND member_uuid=?3 AND song_uuid=?4 AND position<>?5
                AND EXISTS(SELECT 1 FROM playlists WHERE uuid=?2 AND library_root_uuid=?6)",
                params![ends[&item.playlist_uuid],item.playlist_uuid.to_string(),item.item_uuid.to_string(),item.song_uuid.to_string(),item.position,root.to_string()]).map_err(storage)?;
        }
    }
    Ok(())
}
