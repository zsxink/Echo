//! Root-scoped recovery facts for LAN writes. No credential or endpoint tables
//! are exported. Confirmed payloads and immutable local events are kept apart.

mod commit;
mod facts;
mod page;
mod publication;
mod resource;
pub(crate) use page::RemotePage;
#[cfg(test)]
mod tests;

use rusqlite::{params, Connection};
use serde_json::Value;
use uuid::Uuid;

use super::super::support::storage;
use crate::domain::ids::LibraryRootId;
use crate::domain::library::durability::{
    DurableStateChange, LibraryBatch, StateKey, StateKind, StateNamespace, StatePayload,
    StateTarget,
};
use crate::domain::sync::{DeviceId, MutationId};
use crate::error::Error;
use std::collections::{BTreeSet, HashSet};

// Full rescue and focused inbound pages must retain byte-equivalent SQL facts.
const CONFIRMED_PAYLOAD: &str = "json_object('schema','echo.sync.confirmed.v1','object_type',object_type,'object_uuid',object_uuid,'version',object_version,'sequence',commit_seq,'payload',CASE WHEN payload_json IS NULL THEN NULL ELSE json(payload_json) END,'tombstone',json(CASE WHEN is_tombstone=1 THEN 'true' ELSE 'false' END),'changed_at_ms',changed_at_ms)";
const RECEIPT_PAYLOAD: &str = "json_object('schema','echo.sync.receipt.v1','author',origin_device_id,'mutation_id',mutation_id,'payload_digest',payload_digest,'outcome',json(outcome_json),'original_outcome',outcome_json,'received_at',received_at,'sequence',commit_seq)";
const PEER_CURSOR_PAYLOAD: &str = "json_object('schema','echo.sync.peer-cursor.v1','peer',peer_device_id,'sequence',applied_commit_seq,'digest',lower(hex(applied_digest)))";

/// The exact slice of a host-confirmation batch that its focused capture must
/// preserve. `first_sequence` is the first commit sequence this batch can
/// allocate; `entries` are the candidates actually processed by the saved
/// stage operation (including terminal rejections and already-deleted rows,
/// whose origin receipts/cursors still advance).
pub(crate) struct HostConfirmationCapture<'a> {
    pub first_sequence: u64,
    pub entries: &'a [(DeviceId, MutationId)],
}

/// Capture only immutable allocations created after the verified planning baseline.
pub(crate) fn capture_local_object_mutation(
    connection: &Connection,
    root: LibraryRootId,
    object: crate::domain::sync::ObjectKey,
    _library_id: crate::domain::library::LibraryId,
    author: crate::domain::sync::DeviceId,
    after_sequence: u64,
) -> Result<Vec<DurableStateChange>, Error> {
    let Some(namespace) = sync_namespace(connection, &root.to_string())? else {
        // A standalone library has no sync queue. Do not manufacture
        // LocalUnbound protocol events for ordinary local edits.
        return Ok(Vec::new());
    };
    let (kind, object_uuid) = super::apply::object_identity(object);
    let mut statement = connection.prepare(
        "SELECT json_object('schema','echo.sync.mutation.v1','mutation_id',mutation_id,'author',origin_device_id,'sequence',origin_seq,'predecessor',previous_mutation_id,'object_type',object_type,'object_uuid',object_uuid,'operation',operation,'revision',local_revision,'base_version',base_object_version,'payload',json(payload_json),'payload_digest',payload_digest,'original_body',payload_json,'original_resources_body',resource_refs_json,'status',status,'outcome',CASE WHEN outcome_json IS NULL THEN NULL ELSE json(outcome_json) END,'changed_at_ms',created_at,'resources',json(resource_refs_json)) FROM sync_mutations WHERE local_root_uuid=?1 AND object_type=?5 AND object_uuid=?2 AND origin_device_id=?3 AND origin_seq>?4 ORDER BY origin_seq",
    ).map_err(storage)?;
    let rows = statement
        .query_map(
            params![
                root.to_string(),
                object_uuid,
                author.as_uuid().to_string(),
                after_sequence,
                kind,
            ],
            |row| row.get::<_, String>(0),
        )
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    if rows.len() != 1 {
        return Err(Error::conflict(
            "playlist edit must freeze exactly one new mutation",
        ));
    }
    let payload: Value = serde_json::from_str(&rows[0]).map_err(storage)?;
    if payload["status"].as_str() != Some("pending")
        || !matches!(payload["operation"].as_str(), Some("upsert" | "delete"))
    {
        return Err(Error::conflict(
            "playlist edit allocated unexpected mutation",
        ));
    }
    Ok(facts::mutation(&payload, namespace)?.into_iter().collect())
}

/// Freeze a complete planned playlist body, including its original-asset reference.
pub(crate) fn allocate_local_playlist_snapshot(
    connection: &Connection,
    root: LibraryRootId,
    playlist: crate::domain::ids::PlaylistId,
    payload: &Value,
) -> Result<(), Error> {
    if sync_namespace(connection, &root.to_string())?.is_none() {
        return Ok(());
    }
    let revision = super::enqueue::enqueue_sync_in_root(
        connection,
        &root.to_string(),
        "playlist",
        &playlist.to_string(),
        &serde_json::to_string(payload).map_err(storage)?,
        super::OP_UPSERT,
        None,
    )?;
    super::enqueue::mirror_playlist_revision(connection, playlist, revision)
}

/// Allocate a deletion from a root already verified by the local edit planner.
/// Retained orphan members need not have a canonical SQL row to own this fact.
pub(crate) fn allocate_local_delete(
    connection: &Connection,
    root: LibraryRootId,
    object: crate::domain::sync::ObjectKey,
) -> Result<u64, Error> {
    if sync_namespace(connection, &root.to_string())?.is_none() {
        return Ok(0);
    }
    let (kind, id) = super::apply::object_identity(object);
    let revision = super::enqueue::enqueue_sync_in_root(
        connection,
        &root.to_string(),
        kind,
        &id,
        "{\"tombstone\":true}",
        super::OP_DELETE,
        None,
    )?;
    u64::try_from(revision).map_err(storage)
}

/// Stable, namespace-separated local fact identity; it is not a LAN mutation.
pub(crate) fn identity(namespace: &str, identity: &str) -> Uuid {
    let mut hash = blake3::Hasher::new();
    hash.update(namespace.as_bytes());
    hash.update(&[0]);
    hash.update(identity.as_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash.finalize().as_bytes()[..16]);
    Uuid::from_bytes(bytes)
}

fn values(connection: &Connection, sql: &str, root: &str) -> Result<Vec<Value>, Error> {
    let mut statement = connection.prepare(sql).map_err(storage)?;
    let rows = statement
        .query_map(params![root], |row| row.get::<_, String>(0))
        .map_err(storage)?;
    rows.map(|row| serde_json::from_str(&row.map_err(storage)?).map_err(storage))
        .collect()
}

/// Portable sync facts, scoped to one local library. The active protocol context
/// and archived contexts share a layout, but trust is intentionally not restored.
pub(crate) fn export_sync_state(
    connection: &Connection,
    root: LibraryRootId,
) -> Result<Vec<DurableStateChange>, Error> {
    export_sync_state_scoped(connection, root, None)
}

/// Focused host-confirmation variant. `None` is the full exporter; `Some`
/// keeps only state created by the given commit range and processed entries,
/// while still running the same receipt/confirmation completion logic.
#[allow(clippy::too_many_lines)]
pub(crate) fn export_sync_state_scoped(
    connection: &Connection,
    root: LibraryRootId,
    confirmation: Option<&HostConfirmationCapture<'_>>,
) -> Result<Vec<DurableStateChange>, Error> {
    let root_string = root.to_string();
    let mut state = if confirmation.is_some() {
        Vec::new()
    } else {
        super::super::durability_backfill::export_playback_events(connection, root)?
    };
    // Every mutation keeps its exact original body, author, predecessor, frozen
    // time and revision, including terminal outcomes. A new author cannot send it.
    let mutation_payload = "json_object('schema','echo.sync.mutation.v1','mutation_id',mutation_id,'author',origin_device_id,'sequence',origin_seq,'predecessor',previous_mutation_id,'object_type',object_type,'object_uuid',object_uuid,'operation',operation,'revision',local_revision,'base_version',base_object_version,'payload',json(payload_json),'payload_digest',payload_digest,'original_body',payload_json,'original_resources_body',resource_refs_json,'status',status,'outcome',CASE WHEN outcome_json IS NULL THEN NULL ELSE json(outcome_json) END,'changed_at_ms',created_at,'resources',json(resource_refs_json))";
    let mutations = match confirmation {
        Some(confirmation) => values_for_entries(
            connection,
            &format!(
                "SELECT {mutation_payload} FROM sync_mutations WHERE (origin_device_id,mutation_id) IN (VALUES {{}}) ORDER BY origin_device_id,origin_seq,mutation_id"
            ),
            confirmation.entries,
        )?,
        None => values(
            connection,
            &format!(
                "SELECT {mutation_payload} FROM sync_mutations WHERE local_root_uuid=?1 ORDER BY origin_device_id,origin_seq,mutation_id"
            ),
            &root_string,
        )?,
    };
    for payload in mutations {
        // These historical rows have no freeze-time binding column. Never
        // infer one from today's selected context or credentials.
        state.extend(facts::mutation(
            &payload,
            StateNamespace::LegacyEvidence { source_root: root },
        )?);
    }
    let active: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM sync_active_context WHERE singleton=1 AND local_root_uuid=?1)", params![root_string], |row| row.get(0)).map_err(storage)?;
    // These tables are already scoped by the selected binding. Never export
    // another root's active ledger while backing up an inactive local library.
    let prefix = if active { "" } else { "archived_" };
    let scope = if active {
        "?1 IS NOT NULL"
    } else {
        "context_root=?1"
    };
    let context_namespace = facts::context_namespace(connection, &root_string, active)?;
    let queries: Vec<(StateKind, &'static str, String)> = confirmation.map_or_else(
        || context_queries(prefix, scope).into_iter().collect(),
        |confirmation| {
            scoped_context_queries(prefix, scope, confirmation.first_sequence)
                .into_iter()
                .collect()
        },
    );
    for (kind, namespace, query) in queries {
        for payload in values(connection, &query, &root_string)? {
            let namespace_scope = if namespace == "commit" {
                StateNamespace::Bound {
                    binding: facts::binding(&payload)?,
                }
            } else {
                context_namespace
                    .clone()
                    .unwrap_or(StateNamespace::LegacyEvidence { source_root: root })
            };
            let fact = scoped_fact(namespace_scope, namespace, payload)?;
            debug_assert_eq!(kind, fact.kind);
            state.push(fact);
        }
    }
    if let Some(confirmation) = confirmation {
        // Receipts are keyed by the processed entries, not by commit sequence:
        // terminal rejections never allocate a commit but still need evidence.
        for payload in values_for_entries(
            connection,
            &format!(
                "SELECT {RECEIPT_PAYLOAD} FROM sync_inbox WHERE (origin_device_id,mutation_id) IN (VALUES {{}}) ORDER BY origin_device_id,mutation_id"
            ),
            confirmation.entries,
        )? {
            let namespace_scope = context_namespace
                .clone()
                .unwrap_or(StateNamespace::LegacyEvidence { source_root: root });
            state.push(scoped_fact(namespace_scope, "receipt", payload)?);
        }
        // Origin cursors advance for every processed entry, including terminal
        // rejections and already-deleted rows that never allocate a commit.
        let origins = confirmation
            .entries
            .iter()
            .map(|(author, _)| author.as_uuid().to_string())
            .collect::<BTreeSet<_>>();
        if !origins.is_empty() {
            for payload in values_for_ids(
                connection,
                &format!(
                    "SELECT json_object('schema','echo.sync.origin-cursor.v1','author',origin_device_id,'sequence',origin_seq,'mutation_id',last_mutation_id) FROM {prefix}sync_origin_cursors WHERE {scope} AND origin_device_id IN ({{}}) ORDER BY origin_device_id"
                ),
                &root_string,
                &origins,
            )? {
                state.push(scoped_fact(
                    context_namespace
                        .clone()
                        .unwrap_or(StateNamespace::LegacyEvidence { source_root: root }),
                    "origin",
                    payload,
                )?);
            }
        }
    }
    complete_confirmations(&mut state)?;
    if confirmation.is_none() {
        // Physical associations only become ready after verified publication. The
        // full publication also preserves pending claims and their retained bytes.
        for payload in values(
            connection,
            &format!(
                "SELECT {} FROM sync_remote_publications WHERE local_root_uuid=?1 ORDER BY operation_uuid",
                resource::PAYLOAD
            ),
            &root_string,
        )? {
            state.push(resource::from_payload(root, payload)?);
        }
        for payload in values(
            connection,
            "SELECT json_object('schema','echo.sync.local-origin.v1','author',origin_device_id,'sequence',origin_seq,'mutation_id',last_mutation_id) FROM sync_local_origin_cursors WHERE local_root_uuid=?1 ORDER BY origin_device_id",
            &root_string,
        )? {
            let target = StateTarget::LocalOriginCursor {
                author: crate::domain::sync::DeviceId::from_uuid(parse_uuid(&payload, "author")?),
            };
            state.push(DurableStateChange::scoped(
                StateKey {
                    namespace: StateNamespace::LegacyEvidence { source_root: root },
                    target,
                },
                payload,
            )?);
        }
    }
    Ok(state)
}

pub(crate) struct HostConfirmationDelta {
    pub records: Vec<crate::domain::library::PortableRecordEnvelope>,
    pub state: Vec<DurableStateChange>,
}

/// Capture exactly the SQL after-image a host confirmation batch needs.
///
/// Returning `None` means the caller must use the existing full capture. This
/// happens for inactive/archived contexts, contexts without a bound namespace,
/// and any batch touching the library root (whose record cannot be scoped to a
/// subset).
pub(crate) fn capture_host_confirmation_delta(
    connection: &Connection,
    root: LibraryRootId,
    capture: &HostConfirmationCapture<'_>,
) -> Result<Option<HostConfirmationDelta>, Error> {
    let root_string = root.to_string();
    let active: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sync_active_context WHERE singleton=1 AND local_root_uuid=?1)",
            [&root_string],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if !active || sync_namespace(connection, &root_string)?.is_none() {
        return Ok(None);
    }
    let mut statement = connection
        .prepare(
            "SELECT json_object('object_type',object_type,'object_uuid',object_uuid) FROM sync_object_versions WHERE commit_seq >= ?1",
        )
        .map_err(storage)?;
    let rows = statement
        .query_map(
            [i64::try_from(capture.first_sequence).map_err(storage)?],
            |row| row.get::<_, String>(0),
        )
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    let mut objects = Vec::with_capacity(rows.len());
    let mut unique = HashSet::with_capacity(rows.len());
    for raw in rows {
        let payload: Value = serde_json::from_str(&raw).map_err(storage)?;
        let object = facts::object(&payload)?;
        if matches!(object, crate::domain::sync::ObjectKey::LibraryRoot(_)) {
            // Root-level projections may include any descendant; only the full
            // exporter can prove completeness.
            return Ok(None);
        }
        if unique.insert(object) {
            objects.push(object);
        }
    }
    let records = super::super::durability_backfill::export_library_records_scoped(
        connection,
        root,
        Some(&objects),
    )?;
    let state = export_sync_state_scoped(connection, root, Some(capture))?;
    Ok(Some(HostConfirmationDelta { records, state }))
}

fn scoped_context_queries(
    prefix: &str,
    scope: &str,
    first_sequence: u64,
) -> [(StateKind, &'static str, String); 5] {
    [
        (
            StateKind::Confirmed,
            "object",
            format!(
                "SELECT {CONFIRMED_PAYLOAD} FROM {prefix}sync_object_versions WHERE {scope} AND commit_seq >= {first_sequence} ORDER BY object_type,object_uuid"
            ),
        ),
        (
            StateKind::Alias,
            "song-alias",
            format!(
                "SELECT json_object('schema','echo.sync.song-alias.v1','alias',alias_song_uuid,'canonical',canonical_song_uuid,'sequence',commit_seq) FROM {prefix}sync_song_aliases WHERE {scope} AND commit_seq >= {first_sequence} ORDER BY alias_song_uuid"
            ),
        ),
        (
            StateKind::Alias,
            "member-alias",
            format!(
                "SELECT json_object('schema','echo.sync.member-alias.v1','playlist',playlist_uuid,'alias',alias_member_uuid,'canonical',canonical_member_uuid,'sequence',commit_seq) FROM {prefix}sync_member_aliases WHERE {scope} AND commit_seq >= {first_sequence} ORDER BY playlist_uuid,alias_member_uuid"
            ),
        ),
        (
            StateKind::SyncLedger,
            "commit",
            format!(
                "SELECT {} FROM {prefix}sync_commits WHERE {scope} AND commit_seq >= {first_sequence} ORDER BY commit_seq",
                publication::LEDGER_PAYLOAD
            ),
        ),
        (
            StateKind::Conflict,
            "conflict",
            format!(
                "SELECT json_object('schema','echo.sync.conflict.v1','id',conflict_id,'object_type',object_type,'object_uuid',object_uuid,'replaced_version',replaced_version,'accepted_version',accepted_version,'replaced',json(replaced_payload_json),'accepted',json(accepted_payload_json),'resolved_at',resolved_at) FROM {prefix}sync_conflicts WHERE {scope} AND accepted_version >= {first_sequence} ORDER BY conflict_id"
            ),
        ),
    ]
}

fn values_for_entries(
    connection: &Connection,
    template: &str,
    entries: &[(DeviceId, MutationId)],
) -> Result<Vec<Value>, Error> {
    let unique = entries
        .iter()
        .map(|(author, mutation)| (author.as_uuid().to_string(), mutation.as_uuid().to_string()))
        .collect::<BTreeSet<_>>();
    let pairs = unique.into_iter().collect::<Vec<_>>();
    let mut values = Vec::new();
    for chunk in pairs.chunks(300) {
        let placeholders = chunk.iter().map(|_| "(?,?)").collect::<Vec<_>>().join(",");
        let sql = template.replace("{}", &placeholders);
        let params = chunk
            .iter()
            .flat_map(|(author, mutation)| [author.clone(), mutation.clone()])
            .collect::<Vec<_>>();
        let mut statement = connection.prepare(&sql).map_err(storage)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(params), |row| {
                row.get::<_, String>(0)
            })
            .map_err(storage)?;
        values.extend(
            rows.map(|row| serde_json::from_str(&row.map_err(storage)?).map_err(storage))
                .collect::<Result<Vec<_>, Error>>()?,
        );
    }
    Ok(values)
}

fn values_for_ids(
    connection: &Connection,
    template: &str,
    root: &str,
    ids: &BTreeSet<String>,
) -> Result<Vec<Value>, Error> {
    let ids = ids.iter().cloned().collect::<Vec<_>>();
    let mut values = Vec::new();
    for chunk in ids.chunks(800) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = template.replace("{}", &placeholders);
        let mut params = Vec::with_capacity(chunk.len() + 1);
        params.push(root.to_owned());
        params.extend(chunk.iter().cloned());
        let mut statement = connection.prepare(&sql).map_err(storage)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(params), |row| {
                row.get::<_, String>(0)
            })
            .map_err(storage)?;
        values.extend(
            rows.map(|row| serde_json::from_str(&row.map_err(storage)?).map_err(storage))
                .collect::<Result<Vec<_>, Error>>()?,
        );
    }
    Ok(values)
}

fn context_queries(prefix: &str, scope: &str) -> [(StateKind, &'static str, String); 8] {
    [
        (
            StateKind::Confirmed,
            "object",
            format!(
                "SELECT {CONFIRMED_PAYLOAD} FROM {prefix}sync_object_versions WHERE {scope} ORDER BY object_type,object_uuid"
            ),
        ),
        (
            StateKind::Alias,
            "song-alias",
            format!(
                "SELECT json_object('schema','echo.sync.song-alias.v1','alias',alias_song_uuid,'canonical',canonical_song_uuid,'sequence',commit_seq) FROM {prefix}sync_song_aliases WHERE {scope} ORDER BY alias_song_uuid"
            ),
        ),
        (
            StateKind::Alias,
            "member-alias",
            format!(
                "SELECT json_object('schema','echo.sync.member-alias.v1','playlist',playlist_uuid,'alias',alias_member_uuid,'canonical',canonical_member_uuid,'sequence',commit_seq) FROM {prefix}sync_member_aliases WHERE {scope} ORDER BY playlist_uuid,alias_member_uuid"
            ),
        ),
        (
            StateKind::SyncLedger,
            "commit",
            format!(
                "SELECT {} FROM {prefix}sync_commits WHERE {scope} ORDER BY commit_seq",
                publication::LEDGER_PAYLOAD
            ),
        ),
        (
            StateKind::Receipt,
            "receipt",
            format!(
                "SELECT {RECEIPT_PAYLOAD} FROM {prefix}sync_inbox WHERE {scope} ORDER BY origin_device_id,mutation_id"
            ),
        ),
        (
            StateKind::Cursor,
            "origin",
            format!(
                "SELECT json_object('schema','echo.sync.origin-cursor.v1','author',origin_device_id,'sequence',origin_seq,'mutation_id',last_mutation_id) FROM {prefix}sync_origin_cursors WHERE {scope} ORDER BY origin_device_id"
            ),
        ),
        (
            StateKind::Cursor,
            "peer",
            format!(
                "SELECT {PEER_CURSOR_PAYLOAD} FROM {prefix}sync_peer_cursors WHERE {scope} ORDER BY peer_device_id"
            ),
        ),
        (
            StateKind::Conflict,
            "conflict",
            format!(
                "SELECT json_object('schema','echo.sync.conflict.v1','id',conflict_id,'object_type',object_type,'object_uuid',object_uuid,'replaced_version',replaced_version,'accepted_version',accepted_version,'replaced',json(replaced_payload_json),'accepted',json(accepted_payload_json),'resolved_at',resolved_at) FROM {prefix}sync_conflicts WHERE {scope} ORDER BY conflict_id"
            ),
        ),
    ]
}

fn scoped_fact(
    namespace: StateNamespace,
    family: &str,
    payload: Value,
) -> Result<DurableStateChange, Error> {
    let key = StateKey {
        namespace,
        target: facts::target(family, &payload)?,
    };
    if family == "receipt" {
        // Replica outcomes remain v1 evidence; only complete host confirmations
        // may be upgraded. Neither exporter may infer missing receipt fields.
        let mut complete = payload.clone();
        complete["schema"] = Value::from("echo.sync.receipt.v2");
        if let Ok(receipt) = DurableStateChange::scoped(key.clone(), complete) {
            return Ok(receipt);
        }
    }
    DurableStateChange::scoped(key, payload)
}

fn complete_confirmations(states: &mut [DurableStateChange]) -> Result<(), Error> {
    let ledgers: std::collections::BTreeMap<_, _> = states
        .iter()
        .filter(|state| state.kind == StateKind::SyncLedger)
        .map(|state| {
            Ok((
                (
                    serde_json::to_string(&state.key.as_ref().map(|key| &key.namespace))
                        .map_err(storage)?,
                    sequence(&state.payload),
                ),
                // The ledger stays in its stored bytes. A parsed tree of every
                // ledger would hold the whole page in memory just to copy five
                // fields out of it.
                state.payload.clone(),
            ))
        })
        .collect::<Result<_, Error>>()?;
    for state in states
        .iter_mut()
        .filter(|state| state.kind == StateKind::Confirmed)
    {
        let Some(key) = state.key.clone() else {
            continue;
        };
        let namespace = serde_json::to_string(&Some(&key.namespace)).map_err(storage)?;
        let Some(ledger) = ledgers.get(&(namespace, sequence(&state.payload))) else {
            continue;
        };
        let Ok(payload) = state.payload.clone().mutate(|payload| {
            payload["schema"] = Value::from("echo.sync.confirmed.v2");
            if payload["tombstone"] == Value::Bool(true) && payload["payload"].is_null() {
                payload["payload"] = serde_json::json!({"tombstone":true});
            }
            for field in [
                "author",
                "mutation_id",
                "original_body",
                "previous_digest",
                "digest",
            ] {
                payload[field] = inherited(ledger, field);
            }
            Ok(())
        }) else {
            continue;
        };
        // Incomplete or conflicting historical evidence stays v1, never gains
        // a guessed event body or today's identity. Already committed v1 stays intact.
        if let Ok(complete) = DurableStateChange::scoped(key, payload) {
            *state = complete;
        }
    }
    Ok(())
}

/// The sequence a ledger or confirmation payload names.
fn sequence(payload: &StatePayload) -> Option<u64> {
    payload.decode_field::<u64>("sequence").ok().flatten()
}

/// One field a confirmation inherits from the ledger it belongs to.
fn inherited(ledger: &StatePayload, field: &str) -> Value {
    ledger
        .decode_field::<Value>(field)
        .ok()
        .flatten()
        .unwrap_or(Value::Null)
}

pub(crate) use commit::{
    apply_resource_projection, apply_resource_projection_batch,
    commit_host_confirmation_batch_projection, commit_host_confirmation_projection,
    commit_projection, commit_publication_batch_projection, commit_publication_projection,
    commit_remote_page_projection, commit_resource_projection, commit_resource_transition,
};

pub(crate) fn active_root(connection: &Connection) -> Result<LibraryRootId, Error> {
    let root: String = connection
        .query_row(
            "SELECT local_root_uuid FROM sync_active_context WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .map_err(storage)?;
    Uuid::parse_str(&root)
        .map(LibraryRootId::from_uuid)
        .map_err(storage)
}
fn text<'a>(payload: &'a Value, name: &str) -> Result<&'a str, Error> {
    payload
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| Error::conflict(format!("invalid sync recovery {name}")))
}
fn parse_uuid(payload: &Value, name: &str) -> Result<Uuid, Error> {
    Uuid::parse_str(text(payload, name)?).map_err(storage)
}

/// Capture the actual events allocated by a planned SQL projection. This
/// runs before the directory commit; reconstructing candidates later would lose
/// original IDs, predecessors, base versions, edit times and immutable bodies.
pub(crate) fn enrich_recovery_batch(
    connection: &Connection,
    root: LibraryRootId,
    batch: &mut LibraryBatch,
) -> Result<(), Error> {
    if sync_namespace(connection, &root.to_string())?.is_none() {
        return Ok(());
    }
    let exact = export_sync_state(connection, root)?;
    let mut positions = std::collections::BTreeMap::new();
    for (index, state) in batch.state.iter().enumerate() {
        // Match the original linear find when input already contains duplicates.
        positions.entry((state.kind, state.id)).or_insert(index);
    }
    for fact in exact {
        if let Some(&index) = positions.get(&(fact.kind, fact.id)) {
            batch.state[index] = fact;
        } else {
            positions.insert((fact.kind, fact.id), batch.state.len());
            batch.state.push(fact);
        }
    }
    Ok(())
}

pub(super) fn sync_namespace(
    connection: &Connection,
    root: &str,
) -> Result<Option<StateNamespace>, Error> {
    let active: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sync_active_context WHERE singleton=1 AND local_root_uuid=?1)",
            [root],
            |row| row.get(0),
        )
        .map_err(storage)?;
    facts::context_namespace(connection, root, active)
}
