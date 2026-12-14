//! Host-local conflict recovery; no historical structural payload is replayed.

use std::collections::{HashMap, HashSet};

use rusqlite::{params, params_from_iter, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::super::support::{now_ms, storage};
use super::super::SqliteDatabase;
use crate::application::ports::{
    HostSyncConflictPort, SyncConflictRecovery, SyncConflictResolution, SyncConflictView,
};
use crate::domain::ids::{LibraryRootId, PlaylistId};
use crate::domain::sync::SyncBinding;
use crate::error::Error;

// Test-only statement counter: the conflict list must issue a fixed number of
// queries per page, not one per conflict. A thread-local keeps concurrent
// tests from observing each other's counts.
#[cfg(test)]
thread_local! {
    static QUERY_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn record_query() {
    QUERY_COUNT.with(|count| count.set(count.get() + 1));
}

#[cfg(test)]
fn reset_query_count() {
    QUERY_COUNT.with(|count| count.set(0));
}

#[cfg(test)]
fn take_query_count() -> usize {
    QUERY_COUNT.with(std::cell::Cell::take)
}

fn require_host(
    connection: &Connection,
    root: LibraryRootId,
    expected: SyncBinding,
) -> Result<(), Error> {
    #[cfg(test)]
    record_query();
    let valid: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_binding b JOIN sync_active_context c ON c.local_root_uuid=b.local_root_uuid JOIN library_roots r ON r.uuid=b.local_root_uuid WHERE b.singleton=1 AND b.role='host' AND b.local_root_uuid=?1 AND b.library_id=?2 AND b.authority_id=?3 AND b.epoch=?4 AND r.is_active=1)",
        params![root.to_string(), expected.library_id.as_uuid().to_string(), expected.authority_id.as_uuid().to_string(), i64::try_from(expected.epoch.as_u64()).map_err(storage)?], |row| row.get(0),
    ).map_err(storage)?;
    if valid {
        Ok(())
    } else {
        Err(Error::conflict(
            "conflict recovery requires the current active host authority",
        ))
    }
}

fn fields(kind: &str, payload: &Value) -> Value {
    let names: &[&str] = match kind {
        "playlist" => &["display_name"],
        "override" => &["title", "artist", "album", "lyrics_text"],
        "favorite" => &["is_favorite"],
        "play-stats" => &["by_device"],
        _ => &[],
    };
    Value::Object(
        names
            .iter()
            .filter_map(|name| {
                payload
                    .get(name)
                    .map(|value| ((*name).to_owned(), value.clone()))
            })
            .collect::<Map<_, _>>(),
    )
}

fn has_user_value_change(kind: &str, replaced: &Value, accepted: &Value) -> bool {
    match kind {
        "favorite" => replaced.get("is_favorite") != accepted.get("is_favorite"),
        "play-stats" => replaced.get("by_device") != accepted.get("by_device"),
        _ => true,
    }
}

fn placeholders(count: usize) -> String {
    vec!["?"; count].join(",")
}

/// A tombstone or pending mutation belongs to a conflict when its object type
/// matches the conflict kind; a song tombstone also covers an override.
fn belongs_to(kind: &str, object_type: &str) -> bool {
    object_type == kind || (object_type == "song" && kind == "override")
}

/// Resolve the recovery fact for every conflict on a page with a fixed number
/// of statements. The candidate set is bounded by the page limit, so one
/// statement per fact table replaces the former per-conflict queries; rows are
/// matched back to each conflict in memory.
fn recovery_batch(
    connection: &Connection,
    root: LibraryRootId,
    entries: &[(String, String)],
) -> Result<Vec<SyncConflictRecovery>, Error> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let mut objects: Vec<&str> = Vec::new();
    let mut seen = HashSet::new();
    for (_, object) in entries {
        if seen.insert(object.as_str()) {
            objects.push(object.as_str());
        }
    }
    let marks = placeholders(objects.len());
    let root = root.to_string();

    let tombstone_types = load_tombstone_types(connection, &root, &objects, &marks)?;
    let (playlists, songs) = load_live_objects(connection, entries, &root, &objects, &marks)?;
    let pending_types = load_pending_types(connection, &root, &objects, &marks)?;

    Ok(entries
        .iter()
        .map(|(kind, object)| {
            if tombstone_types.get(object).is_some_and(|types| {
                types
                    .iter()
                    .any(|object_type| belongs_to(kind, object_type))
            }) {
                return SyncConflictRecovery::FinalDeleted;
            }
            if !matches!(kind.as_str(), "playlist" | "override") {
                return SyncConflictRecovery::Unsupported;
            }
            let exists = if kind == "playlist" {
                playlists.contains(object)
            } else {
                songs.contains(object)
            };
            if !exists {
                return SyncConflictRecovery::Unavailable;
            }
            if pending_types.get(object).is_some_and(|types| {
                types
                    .iter()
                    .any(|object_type| belongs_to(kind, object_type))
            }) {
                SyncConflictRecovery::PendingEdit
            } else {
                SyncConflictRecovery::Available
            }
        })
        .collect())
}

/// Tombstone rows for every conflict object in one statement. The first two
/// tables are library-wide; epoch tombstones are scoped to this root, exactly
/// like the per-conflict predicate they replace.
fn load_tombstone_types(
    connection: &Connection,
    root: &str,
    objects: &[&str],
    marks: &str,
) -> Result<HashMap<String, Vec<String>>, Error> {
    let sql = format!(
        "SELECT object_uuid, object_type FROM sync_object_versions WHERE is_tombstone=1 AND object_uuid IN ({marks}) \
         UNION ALL SELECT object_uuid, object_type FROM tombstones WHERE object_uuid IN ({marks}) \
         UNION ALL SELECT object_uuid, object_type FROM sync_epoch_tombstones WHERE local_root_uuid=? AND object_uuid IN ({marks})"
    );
    let mut parameters: Vec<String> = objects.iter().map(|object| (*object).to_owned()).collect();
    parameters.extend(objects.iter().map(|object| (*object).to_owned()));
    parameters.push(root.to_owned());
    parameters.extend(objects.iter().map(|object| (*object).to_owned()));
    #[cfg(test)]
    record_query();
    let mut statement = connection.prepare(&sql).map_err(storage)?;
    let rows = statement
        .query_map(
            params_from_iter(parameters.iter().map(String::as_str)),
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(storage)?;
    let mut tombstone_types: HashMap<String, Vec<String>> = HashMap::new();
    for row in rows {
        let (object, object_type) = row.map_err(storage)?;
        tombstone_types.entry(object).or_default().push(object_type);
    }
    Ok(tombstone_types)
}

/// Live playlist/song rows backing each conflict kind in one statement per
/// table, and only when the page actually contains that kind.
fn load_live_objects(
    connection: &Connection,
    entries: &[(String, String)],
    root: &str,
    objects: &[&str],
    marks: &str,
) -> Result<(HashSet<String>, HashSet<String>), Error> {
    let mut playlists: HashSet<String> = HashSet::new();
    let mut songs: HashSet<String> = HashSet::new();
    for (kind, table, found) in [
        (
            "playlist",
            "playlists",
            &mut playlists as &mut HashSet<String>,
        ),
        ("override", "songs", &mut songs),
    ] {
        if !entries.iter().any(|(entry_kind, _)| entry_kind == kind) {
            continue;
        }
        let sql =
            format!("SELECT uuid FROM {table} WHERE library_root_uuid=? AND uuid IN ({marks})");
        let mut parameters = vec![root.to_owned()];
        parameters.extend(objects.iter().map(|object| (*object).to_owned()));
        #[cfg(test)]
        record_query();
        let mut statement = connection.prepare(&sql).map_err(storage)?;
        let rows = statement
            .query_map(
                params_from_iter(parameters.iter().map(String::as_str)),
                |row| row.get::<_, String>(0),
            )
            .map_err(storage)?;
        for row in rows {
            found.insert(row.map_err(storage)?);
        }
    }
    Ok((playlists, songs))
}

/// Pending mutation types for every conflict object in one statement.
fn load_pending_types(
    connection: &Connection,
    root: &str,
    objects: &[&str],
    marks: &str,
) -> Result<HashMap<String, Vec<String>>, Error> {
    let sql = format!(
        "SELECT object_uuid, object_type FROM sync_mutations WHERE local_root_uuid=? AND status='pending' AND object_uuid IN ({marks})"
    );
    let mut parameters = vec![root.to_owned()];
    parameters.extend(objects.iter().map(|object| (*object).to_owned()));
    #[cfg(test)]
    record_query();
    let mut statement = connection.prepare(&sql).map_err(storage)?;
    let rows = statement
        .query_map(
            params_from_iter(parameters.iter().map(String::as_str)),
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(storage)?;
    let mut pending_types: HashMap<String, Vec<String>> = HashMap::new();
    for row in rows {
        let (object, object_type) = row.map_err(storage)?;
        pending_types.entry(object).or_default().push(object_type);
    }
    Ok(pending_types)
}

fn recovery(
    connection: &Connection,
    root: LibraryRootId,
    kind: &str,
    object: &str,
) -> Result<SyncConflictRecovery, Error> {
    // One entry, so the batch helper issues the same statements as the single
    // conflict resolution path and the two cannot drift apart.
    let mut facts = recovery_batch(connection, root, &[(kind.to_owned(), object.to_owned())])?;
    Ok(facts.remove(0))
}

impl HostSyncConflictPort for SqliteDatabase {
    fn host_sync_conflicts(
        &self,
        root: LibraryRootId,
        expected: SyncBinding,
        limit: usize,
    ) -> Result<Vec<SyncConflictView>, Error> {
        self.with_reader(move |connection| {
            // An explicit read transaction keeps the authority check and list
            // on one snapshot while another writer activates a different root.
            let tx = connection.unchecked_transaction().map_err(storage)?;
            require_host(&tx, root, expected)?;
            let visible = {
                #[cfg(test)]
                record_query();
                let mut statement = tx.prepare("SELECT conflict_id,object_type,object_uuid,replaced_version,accepted_version,replaced_payload_json,accepted_payload_json FROM sync_conflicts WHERE resolved_at IS NULL ORDER BY accepted_version DESC,conflict_id").map_err(storage)?;
                let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, i64>(3)?, row.get::<_, i64>(4)?, row.get::<_, String>(5)?, row.get::<_, String>(6)?))).map_err(storage)?;
                let mut visible = Vec::new();
                for row in rows {
                    if visible.len() == limit.clamp(1, 200) {
                        break;
                    }
                    let (id, kind, object, replaced_version, accepted_version, replaced, accepted) = row.map_err(storage)?;
                    let replaced: Value = serde_json::from_str(&replaced).map_err(storage)?;
                    let accepted: Value = serde_json::from_str(&accepted).map_err(storage)?;
                    // Filter no-op conflicts already persisted by older versions;
                    // metadata-only revision changes are not user-facing conflicts.
                    if !has_user_value_change(&kind, &replaced, &accepted) {
                        continue;
                    }
                    visible.push((id, kind, object, replaced_version, accepted_version, replaced, accepted));
                }
                visible
            };
            let entries: Vec<(String, String)> = visible
                .iter()
                .map(|(_, kind, object, ..)| (kind.clone(), object.clone()))
                .collect();
            let recoveries = recovery_batch(&tx, root, &entries)?;
            let mut conflicts = Vec::with_capacity(visible.len());
            for (
                (id, kind, object, replaced_version, accepted_version, replaced, accepted),
                recovery,
            ) in visible.into_iter().zip(recoveries)
            {
                conflicts.push(SyncConflictView {
                    conflict_id: Uuid::parse_str(&id).map_err(storage)?, object_uuid: Uuid::parse_str(&object).map_err(storage)?,
                    replaced_version: u64::try_from(replaced_version).map_err(storage)?, accepted_version: u64::try_from(accepted_version).map_err(storage)?,
                    replaced_fields: fields(&kind, &replaced), accepted_fields: fields(&kind, &accepted),
                    recovery, object_type: kind,
                });
            }
            Ok(conflicts)
        })
    }

    fn resolve_host_sync_conflict(
        &self,
        root: LibraryRootId,
        expected: SyncBinding,
        conflict: Uuid,
        recover_replaced: bool,
    ) -> Result<SyncConflictResolution, Error> {
        self.writer.run(move |connection| {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            require_host(&tx, root, expected)?;
            let row: Option<(String, String, String, Option<i64>)> = tx.query_row("SELECT object_type,object_uuid,replaced_payload_json,resolved_at FROM sync_conflicts WHERE conflict_id=?1", [conflict.to_string()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))).optional().map_err(storage)?;
            let Some((kind, object, replaced, resolved)) = row else { return Ok(SyncConflictResolution::Unavailable); };
            if resolved.is_some() { return Ok(SyncConflictResolution::AlreadyResolved); }
            if recover_replaced {
                match recovery(&tx, root, &kind, &object)? {
                    SyncConflictRecovery::Available => {},
                    SyncConflictRecovery::PendingEdit => return Ok(SyncConflictResolution::PendingEdit),
                    SyncConflictRecovery::FinalDeleted => return Ok(SyncConflictResolution::FinalDeleted),
                    SyncConflictRecovery::Unsupported => return Ok(SyncConflictResolution::Unsupported),
                    SyncConflictRecovery::Unavailable => return Ok(SyncConflictResolution::Unavailable),
                }
                let replaced: Value = serde_json::from_str(&replaced).map_err(storage)?;
                let mut payload = if kind == "playlist" {
                    super::super::statements::playlist_full_snapshot_payload(&tx, PlaylistId::from_uuid(Uuid::parse_str(&object).map_err(storage)?))?
                } else {
                    let json: Option<String> = tx.query_row("SELECT payload_json FROM sync_object_versions WHERE object_type='override' AND object_uuid=?1 AND is_tombstone=0", [&object], |row| row.get(0)).optional().map_err(storage)?.flatten();
                    let Some(json) = json else { return Ok(SyncConflictResolution::Unavailable); };
                    serde_json::from_str(&json).map_err(storage)?
                };
                let values = fields(&kind, &replaced);
                if values.as_object().is_none_or(Map::is_empty) { return Ok(SyncConflictResolution::Unsupported); }
                for (name, value) in values.as_object().expect("fields is an object") {
                    if !(value.is_null() || value.is_string()) { return Err(Error::conflict("historical ordinary value has an invalid shape")); }
                    payload[name] = value.clone();
                }
                if kind == "override" {
                    let revision = super::enqueue::current_outbox_revision(&tx, &kind, &object)?.checked_add(1).ok_or_else(|| Error::conflict("local revision exhausted"))?;
                    let device: String = tx.query_row("SELECT value FROM device_state WHERE key='device_id'", [], |row| row.get(0)).map_err(storage)?;
                    let clock = super::super::statements::advance_object_hlc(&tx, &kind, &object, u64::try_from(now_ms().max(0)).map_err(storage)? / 1000)?;
                    payload["revision"] = serde_json::json!(revision);
                    payload["updated_by_device_id"] = Value::String(device);
                    payload["hlc"] = serde_json::to_value(clock).map_err(storage)?;
                }
                super::projection::project_confirmed_song_state(&tx, &kind, &object, &payload, Some(&root.to_string()))?;
                super::super::statements::enqueue_object_snapshot(&tx, &kind, &object, &payload, super::enqueue::OP_UPSERT)?;
            }
            tx.execute("UPDATE sync_conflicts SET resolved_at=?2 WHERE conflict_id=?1 AND resolved_at IS NULL", params![conflict.to_string(), now_ms()]).map_err(storage)?;
            tx.commit().map_err(storage)?;
            Ok(if recover_replaced { SyncConflictResolution::Recovered } else { SyncConflictResolution::Dismissed })
        })
    }
}

#[cfg(test)]
#[path = "../tests/sync_conflicts.rs"]
mod tests;
