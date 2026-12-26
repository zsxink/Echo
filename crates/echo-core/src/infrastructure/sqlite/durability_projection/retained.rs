//! Stable typed storage, dependency resolution and path-free recovery reporting.
mod artist_cover;
mod dependencies;
mod local_allocation;
mod playlist;
mod resource_publication;
use super::super::support::storage;
use crate::domain::{
    ids::LibraryRootId,
    library::{
        durability::{
            DurableResource, DurableStateChange, LibraryProjectionStatus, LibraryRecoveryRecords,
            PlaybackEvent, ProjectionTarget, ProjectionUnresolvedReason as Reason, StateKind,
            StateNamespace, StateTarget, UnresolvedProjectionRecord,
        },
        PortableRecord, PortableRecordEnvelope,
    },
    sync::ObjectKey,
};
use crate::error::Error;
use rusqlite::{params, Connection, OptionalExtension};

pub(super) fn save(
    c: &Connection,
    root: LibraryRootId,
    records: &[PortableRecordEnvelope],
    states: &[DurableStateChange],
    resources: &[DurableResource],
) -> Result<(), Error> {
    for envelope in records {
        let key = serde_json::to_string(&envelope.record().object_key()?).map_err(storage)?;
        let old: Option<String> = c.query_row("SELECT envelope_json FROM library_recovery_records WHERE library_root_uuid=?1 AND object_key=?2", params![root.to_string(),key], |r| r.get(0)).optional().map_err(storage)?;
        let mut effective = envelope.clone();
        if let Some(old) = old {
            let old: PortableRecordEnvelope = serde_json::from_str(&old).map_err(storage)?;
            if old.record().is_tombstone() && !envelope.record().is_tombstone() {
                continue;
            }
            if let (PortableRecord::PlayStats(before), PortableRecord::PlayStats(after)) =
                (old.record(), envelope.record())
            {
                let mut merged = after.clone();
                for (device, count) in &before.by_device {
                    let bucket = merged.by_device.entry(*device).or_default();
                    *bucket = (*bucket).max(*count);
                }
                effective = PortableRecordEnvelope::new(
                    PortableRecord::PlayStats(merged),
                    envelope.sync_metadata().cloned(),
                )?;
            }
        }
        put(
            c,
            root,
            &key,
            "record",
            Some(Reason::MissingSyncDependency),
            &serde_json::to_string(&effective).map_err(storage)?,
        )?;
    }
    playlist::prepare(c, root, records, states)?;
    for state in states {
        put(
            c,
            root,
            &state_key(state)?,
            "state",
            (state.kind != StateKind::ObjectStore).then_some(Reason::RequiresStateRecovery),
            &serde_json::to_string(state).map_err(storage)?,
        )?;
    }
    for resource in resources {
        put(
            c,
            root,
            &format!("resource:{}", resource.relative_path),
            "resource",
            None,
            &serde_json::to_string(resource).map_err(storage)?,
        )?;
    }
    Ok(())
}
fn put(
    c: &Connection,
    root: LibraryRootId,
    key: &str,
    kind: &str,
    reason: Option<Reason>,
    json: &str,
) -> Result<(), Error> {
    if kind == "state"
        && reason.is_some()
        && is_sync_protocol_state(json)?
        && !has_sync_binding(c, root)?
    {
        // Detached/standalone roots do not retain LAN protocol facts, even when
        // an older immutable journal still contains them.
        return Ok(());
    }
    let pending = reason
        .map(|reason| serde_json::to_string(&reason))
        .transpose()
        .map_err(storage)?;
    c.execute("INSERT INTO library_recovery_records(library_root_uuid,object_key,envelope_json,row_kind,unresolved_reason) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(library_root_uuid,object_key) DO UPDATE SET envelope_json=excluded.envelope_json,row_kind=excluded.row_kind,unresolved_reason=CASE WHEN library_recovery_records.envelope_json=excluded.envelope_json AND library_recovery_records.row_kind=excluded.row_kind THEN library_recovery_records.unresolved_reason ELSE excluded.unresolved_reason END",params![root.to_string(),key,json,kind,pending]).map_err(storage)?;
    Ok(())
}
pub(super) fn state_key(state: &DurableStateChange) -> Result<String, Error> {
    let target = state.key.as_ref().map_or_else(
        || ProjectionTarget::State {
            state_kind: state.kind,
            id: state.id,
        },
        |key| ProjectionTarget::ScopedState { key: key.clone() },
    );
    serde_json::to_string(&target).map_err(storage)
}
pub(super) fn reason(
    c: &Connection,
    root: LibraryRootId,
    key: &str,
    value: Option<Reason>,
) -> Result<(), Error> {
    let value = value
        .map(|v| serde_json::to_string(&v))
        .transpose()
        .map_err(storage)?;
    c.execute("UPDATE library_recovery_records SET unresolved_reason=?3 WHERE library_root_uuid=?1 AND object_key=?2 AND unresolved_reason IS NOT ?3",params![root.to_string(),key,value]).map_err(storage)?;
    Ok(())
}
pub(super) fn read(c: &Connection, root: LibraryRootId) -> Result<LibraryRecoveryRecords, Error> {
    let mut statement = c.prepare("SELECT row_kind,envelope_json FROM library_recovery_records WHERE library_root_uuid=?1 ORDER BY object_key").map_err(storage)?;
    let rows = statement
        .query_map([root.to_string()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(storage)?;
    let mut result = LibraryRecoveryRecords::default();
    for row in rows {
        let (kind, json) = row.map_err(storage)?;
        match kind.as_str() {
            "record" => result
                .records
                .push(serde_json::from_str(&json).map_err(storage)?),
            "state" => result
                .state
                .push(serde_json::from_str(&json).map_err(storage)?),
            "resource" => result
                .resources
                .push(serde_json::from_str(&json).map_err(storage)?),
            _ => return Err(Error::conflict("unknown retained recovery row kind")),
        }
    }
    Ok(result)
}

/// Read only the rows an ordinary projection still has to act on.
///
/// The retained catalog holds one row per projected object, so its **record**
/// rows grow with the library: a 10,000-song library retains ten thousand
/// song facts, and every one of them was decoded on every projection pass
/// only to discover that nothing was pending.
///
/// The catalog is therefore read in four narrower queries:
///
/// 1. the **pending** records — the only records this pass retries;
/// 2. the **tombstone** records — the "has this parent been deleted?"
///    evidence every pending fact is checked against;
/// 3. the **state** and **resource** rows, read whole;
/// 4. the **song** records a pending publication refers to — the committed
///    media location a published resource is compared against by
///    [`resource_publication::project`].
///
/// The **state** and **resource** rows do not grow with the library — one
/// claim per scan, one resource per published file — and the projection needs
/// all of them: the allocation index pairs a mutation with its disposition
/// across the whole state set, and a publication is complete only when its
/// resources are all retained.
///
/// The rows are collected **by their object key**, so a row reached by two
/// queries is retained once and the retained order stays the catalog's own
/// object-key order — the order the full read produced.
fn read_for_retry(
    c: &Connection,
    root: LibraryRootId,
    pending: &std::collections::BTreeSet<String>,
) -> Result<LibraryRecoveryRecords, Error> {
    let mut rows: std::collections::BTreeMap<String, (String, String)> =
        std::collections::BTreeMap::default();
    let root_text = root.to_string();
    // 1. The pending **records** are the rows this pass retries. The state and
    //    resource rows are read whole by the third query, so reading them
    //    here as well would retain each of them twice.
    let mut statement = c
        .prepare(
            "SELECT object_key,row_kind,envelope_json FROM library_recovery_records \
             WHERE library_root_uuid=?1 AND row_kind='record' \
             AND unresolved_reason IS NOT NULL",
        )
        .map_err(storage)?;
    let found = statement
        .query_map([root_text.clone()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(storage)?;
    for row in found {
        let (key, kind, json) = row.map_err(storage)?;
        if !pending.contains(&key) {
            continue;
        }
        rows.insert(key, (kind, json));
    }
    // 2. The tombstone records answer the "has this parent been deleted?"
    //    question for every pending fact. They are retained evidence in their
    //    own right, so they are read even when they are already resolved.
    let mut statement = c
        .prepare(
            "SELECT object_key,row_kind,envelope_json FROM library_recovery_records \
             WHERE library_root_uuid=?1 AND row_kind='record' \
             AND json_extract(envelope_json,'$.record.type')='tombstone'",
        )
        .map_err(storage)?;
    let found = statement
        .query_map([root_text.clone()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(storage)?;
    for row in found {
        let (key, kind, json) = row.map_err(storage)?;
        rows.insert(key, (kind, json));
    }
    // 3. The state and resource rows do not grow with the library, and the
    //    projection needs all of them: the allocation index pairs a mutation
    //    with its disposition across the whole state set, and a publication is
    //    complete only when every resource it names is retained.
    let mut statement = c
        .prepare(
            "SELECT object_key,row_kind,envelope_json FROM library_recovery_records \
             WHERE library_root_uuid=?1 AND row_kind<>'record' \
             AND (row_kind<>'state' OR json_extract(envelope_json,'$.kind')<>'object_store')",
        )
        .map_err(storage)?;
    let found = statement
        .query_map([root_text.clone()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(storage)?;
    for row in found {
        let (key, kind, json) = row.map_err(storage)?;
        rows.insert(key, (kind, json));
    }
    // 4. The song records carry the committed media location that a published
    //    resource is compared against. Only the songs a pending publication
    //    refers to are read: the whole song catalog grows with the library, and
    //    a pass with no pending publication needs none of it.
    let mut states = Vec::new();
    for (kind, json) in rows.values() {
        if kind == "state" {
            states.push(serde_json::from_str::<DurableStateChange>(json).map_err(storage)?);
        }
    }
    for song in pending_songs(&states)? {
        let mut statement = c
            .prepare(
                "SELECT object_key,row_kind,envelope_json FROM library_recovery_records \
                 WHERE library_root_uuid=?1 AND object_key=?2 AND row_kind='record'",
            )
            .map_err(storage)?;
        let mut found = statement
            .query([root_text.clone(), song])
            .map_err(storage)?;
        if let Some(row) = found.next().map_err(storage)? {
            let key = row.get::<_, String>(0).map_err(storage)?;
            let kind = row.get::<_, String>(1).map_err(storage)?;
            let json = row.get::<_, String>(2).map_err(storage)?;
            rows.insert(key, (kind, json));
        }
    }
    let mut result = LibraryRecoveryRecords::default();
    for (kind, json) in rows.values() {
        push_row(&mut result, kind, json)?;
    }
    Ok(result)
}

/// The songs a pending publication refers to.
///
/// A pending resource location names the song it publishes. The projection
/// compares that publication against the song's committed media location, so
/// only those songs are read back from the retained catalog.
fn pending_songs(
    states: &[DurableStateChange],
) -> Result<std::collections::BTreeSet<String>, Error> {
    let mut songs = std::collections::BTreeSet::new();
    for state in states {
        if state.kind != StateKind::ResourceLocation {
            continue;
        }
        let Some(key) = &state.key else { continue };
        let StateTarget::ResourceLocation { object } = key.target else {
            continue;
        };
        let ObjectKey::Song(song) = object else {
            continue;
        };
        songs.insert(serde_json::to_string(&ObjectKey::Song(song)).map_err(storage)?);
    }
    Ok(songs)
}
fn push_row(result: &mut LibraryRecoveryRecords, kind: &str, json: &str) -> Result<(), Error> {
    match kind {
        "record" => result
            .records
            .push(serde_json::from_str(json).map_err(storage)?),
        "state" => result
            .state
            .push(serde_json::from_str(json).map_err(storage)?),
        "resource" => result
            .resources
            .push(serde_json::from_str(json).map_err(storage)?),
        _ => return Err(Error::conflict("unknown retained recovery row kind")),
    }
    Ok(())
}
pub(super) fn artist_cover_original(
    c: &Connection,
    root: LibraryRootId,
    artist_key: &str,
) -> Result<Option<crate::domain::library::PortableAssetReference>, Error> {
    artist_cover::read(c, root, artist_key)
}
pub(super) fn retry(
    c: &Connection,
    root: LibraryRootId,
    library: Option<crate::domain::library::LibraryId>,
) -> Result<(), Error> {
    let sync_bound = has_sync_binding(c, root)?;
    if !sync_bound {
        // Purge protocol facts written by earlier versions on the next ordinary
        // projection. The directory journal remains the authority for local
        // catalog records, but detached LAN state is not part of a local view.
        purge_standalone_sync_data(c, root)?;
        c.execute(
            "DELETE FROM library_recovery_records WHERE library_root_uuid=?1 AND row_kind='state' AND (json_extract(envelope_json,'$.key.namespace.scope') IN ('bound','local_unbound','legacy_evidence') OR json_extract(envelope_json,'$.payload.schema') LIKE 'echo.sync.%')",
            [root.to_string()],
        )
        .map_err(storage)?;
    }
    let t0 = std::time::Instant::now();
    let pending = pending_keys(c, root)?;
    let t2 = std::time::Instant::now();
    let retained = read_for_retry(c, root, &pending)?;
    let t1 = std::time::Instant::now();
    retry_retained_records(c, root, &retained, &pending, sync_bound)?;
    let t3 = std::time::Instant::now();
    if std::env::var_os("ECHO_EDIT_TRACE").is_some() {
        eprintln!(
            "ECHO_EDIT_TRACE stage=retained.read elapsed_ms={:.3} pending_scan_ms={:.3} retry_records_ms={:.3} records={} states={} resources={}",
            (t1 - t0).as_secs_f64() * 1_000.0,
            (t2 - t0).as_secs_f64() * 1_000.0,
            (t3 - t2).as_secs_f64() * 1_000.0,
            retained.records.len(),
            retained.state.len(),
            retained.resources.len(),
        );
    }
    let mut allocations = local_allocation::AllocationIndex::new(&retained.state)?;
    for state in &retained.state {
        let key = state_key(state)?;
        // Sync protocol facts are not library-projection work in single-device
        // mode. Keep their retained evidence for compatibility, but clear any
        // old catalog-recovery marker and leave them to sync-specific flows.
        if state.key.as_ref().is_some_and(|key| {
            matches!(
                &key.namespace,
                StateNamespace::Bound { .. }
                    | StateNamespace::LegacyEvidence { .. }
                    | StateNamespace::LocalUnbound { .. }
            )
        }) {
            if sync_bound {
                // A bound protocol fact is consumed only by a validated sync
                // recovery, which owns its unresolved marker. Its allocation
                // fence is different: the next interactive edit reads the
                // local origin cursor to reserve its sequence, and the
                // planning transaction is rolled back, so this projection is
                // the only place that persists it. Restore the fence and
                // leave the marker to sync recovery.
                local_allocation::restore_indexed(c, root, library, state, &mut allocations)?;
                continue;
            }
            // Detached protocol facts were removed before reading `retained`;
            // this guard only protects legacy rows from unexpected JSON shape.
            continue;
        }
        // Only newly written or still-pending local state rows are retried.
        if !pending.contains(&key) {
            continue;
        }
        let unresolved = if state.kind == StateKind::Claim
            && state.payload["version"] == 1
            && state.payload["kind"] == "ingestion"
            && state.payload["active"] == false
        {
            // Completed import/scan claims are retained as immutable recovery
            // evidence, but they no longer represent work to recover. Keeping
            // them out of the unresolved projection prevents one false issue
            // per ingested song from accumulating forever.
            None
        } else if state.kind == StateKind::ResourceLocation {
            resource_publication::project(c, root, library, state, &retained)?
        } else if state.kind == StateKind::ArtistCover {
            artist_cover::project(c, root, library, state)?
        } else if state.kind == StateKind::PlaybackEvent {
            let event: PlaybackEvent =
                serde_json::from_value(state.payload.clone()).map_err(storage)?;
            let dependency = dependencies::song(c, root, event.song_uuid, &retained.records)?;
            if dependency.is_none() {
                let existing: Option<String> = c.query_row("SELECT song_uuid FROM recorded_play_sessions WHERE playback_session_uuid=?1",[state.id.to_string()], |r| r.get(0)).optional().map_err(storage)?;
                if existing
                    .as_ref()
                    .is_some_and(|id| id != &event.song_uuid.to_string())
                {
                    Some(Reason::IdentityConflict)
                } else {
                    c.execute("INSERT OR IGNORE INTO recorded_play_sessions(playback_session_uuid,song_uuid,recorded_at) VALUES(?1,?2,?3)",params![state.id.to_string(),event.song_uuid.to_string(),event.recorded_at]).map_err(storage)?;
                    None
                }
            } else {
                dependency
            }
        } else {
            local_allocation::restore_indexed(c, root, library, state, &mut allocations)?
        };
        reason(c, root, &key, unresolved)?;
    }
    Ok(())
}

/// The retained rows that still carry an unresolved reason.
///
/// Only these rows are retried, so they are the only ones an ordinary
/// projection has to look at. The query is index-backed: a resolved catalog
/// has no pending rows at all, and answering that question must not cost a
/// scan of the whole retained set.
fn pending_keys(
    c: &Connection,
    root: LibraryRootId,
) -> Result<std::collections::BTreeSet<String>, Error> {
    let mut statement = c
        .prepare(
            "SELECT object_key FROM library_recovery_records \
             WHERE library_root_uuid=?1 AND unresolved_reason IS NOT NULL",
        )
        .map_err(storage)?;
    let keys = statement
        .query_map([root.to_string()], |row| row.get::<_, String>(0))
        .map_err(storage)?
        .collect::<Result<std::collections::BTreeSet<_>, _>>()
        .map_err(storage)?;
    Ok(keys)
}

/// The narrowed read, exposed for the equivalence regression test.
#[cfg(test)]
pub(super) fn read_for_retry_for_test(
    c: &Connection,
    root: LibraryRootId,
    pending: &std::collections::BTreeSet<String>,
) -> Result<LibraryRecoveryRecords, Error> {
    read_for_retry(c, root, pending)
}

/// The pending keys, exposed for the equivalence regression test.
#[cfg(test)]
pub(super) fn pending_keys_for_test(
    c: &Connection,
    root: LibraryRootId,
) -> Result<std::collections::BTreeSet<String>, Error> {
    pending_keys(c, root)
}

fn retry_retained_records(
    c: &Connection,
    root: LibraryRootId,
    retained: &LibraryRecoveryRecords,
    pending: &std::collections::BTreeSet<String>,
    sync_bound: bool,
) -> Result<(), Error> {
    let mut retry_records = Vec::new();
    for envelope in &retained.records {
        let key = serde_json::to_string(&envelope.record().object_key()?).map_err(storage)?;
        if pending.contains(&key) {
            retry_records.push(envelope.clone());
        }
    }
    retry_records.sort_by_key(|e| match e.record() {
        PortableRecord::Tombstone(_) => 0,
        PortableRecord::Song(_) => 1,
        PortableRecord::Playlist(_) => 2,
        _ => 3,
    });
    // An envelope whose `sync` block claims a host version the verified ledger
    // cannot prove stays a retained candidate. The local value is still
    // projected (the directory is the source of truth), but the row keeps
    // reporting the unproven claim so nothing treats it as a confirmed
    // baseline. The bytes themselves are never rewritten here.
    let mut unproven = std::collections::BTreeSet::new();
    for envelope in &retry_records {
        if super::confirmation::unproven(c, envelope)? {
            unproven
                .insert(serde_json::to_string(&envelope.record().object_key()?).map_err(storage)?);
        }
    }
    // Release positions for the retained membership identities as a set, so
    // valid reorderings (including swaps) do not collide with their old slots.
    // The row itself survives the release, parked at the end of its playlist:
    // its saved added_at and identity stay replaceable by the re-projection
    // instead of being discarded. A member whose dependencies are still
    // unresolved keeps its projected row: retrying must never discard a saved
    // fact it cannot replace.
    for envelope in &retry_records {
        if let PortableRecord::PlaylistItem(item) = envelope.record() {
            if dependencies::unresolved(c, root, envelope, &retained.records)?.is_none() {
                c.execute("UPDATE playlist_songs SET position=(SELECT COALESCE(MAX(parked.position),-1)+1 FROM playlist_songs parked WHERE parked.playlist_uuid=playlist_songs.playlist_uuid) WHERE member_uuid=?1 AND playlist_uuid IN (SELECT uuid FROM playlists WHERE library_root_uuid=?2)", params![item.item_uuid.to_string(),root.to_string()]).map_err(storage)?;
            }
        }
    }
    for envelope in &retry_records {
        let key = serde_json::to_string(&envelope.record().object_key()?).map_err(storage)?;
        let unresolved = dependencies::unresolved(c, root, envelope, &retained.records)?;
        if unresolved.is_none() {
            super::records::project_record(c, root, envelope)?;
            if !sync_bound {
                restore_local_revision(c, envelope)?;
            }
        }
        let reported = unresolved.or_else(|| {
            unproven
                .contains(&key)
                .then_some(Reason::UnverifiedConfirmationMetadata)
        });
        reason(c, root, &key, reported)?;
    }
    Ok(())
}

/// A standalone root keeps no protocol state, so its directory record is the
/// only durable carrier of an object's local revision. Reflect that version
/// fact back into the allocation fence: the planning transaction that minted
/// it is rolled back, and without this the next edit would restart the counter
/// at 1 instead of continuing it. Only the per-object counter is restored;
/// no mutation, outbox row or origin cursor is created (SYN-R06-S04).
fn restore_local_revision(c: &Connection, envelope: &PortableRecordEnvelope) -> Result<(), Error> {
    let (kind, object) = crate::infrastructure::sqlite::sync::apply::object_identity(
        envelope.record().object_key()?,
    );
    let revision = i64::try_from(envelope.record().revision().as_u64()).unwrap_or(i64::MAX);
    c.execute(
        "INSERT INTO sync_local_highwater(object_type,object_uuid,local_revision) VALUES(?1,?2,?3) ON CONFLICT(object_type,object_uuid) DO UPDATE SET local_revision=excluded.local_revision WHERE local_revision<excluded.local_revision",
        params![kind, object, revision],
    )
    .map_err(storage)?;
    Ok(())
}

fn has_sync_binding(c: &Connection, root: LibraryRootId) -> Result<bool, Error> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_binding WHERE singleton=1 AND local_root_uuid=?1) OR EXISTS(SELECT 1 FROM archived_sync_binding WHERE context_root=?1 AND local_root_uuid=?1)",
        [root.to_string()],
        |row| row.get(0),
    )
    .map_err(storage)
}

fn purge_standalone_sync_data(c: &Connection, root: LibraryRootId) -> Result<(), Error> {
    let root = root.to_string();
    for table in [
        "sync_outbox",
        "sync_mutations",
        "sync_local_origin_cursors",
        "sync_remote_publication_claims",
    ] {
        c.execute(
            &format!("DELETE FROM {table} WHERE local_root_uuid=?1"),
            [root.as_str()],
        )
        .map_err(storage)?;
    }
    // Only in-flight publications are protocol work. A completed publication
    // and its locations are the durable record of where synced media actually
    // lives (LD-08); deleting them would lose the association the scan, watch
    // and playback paths need in single-device mode.
    c.execute(
        "DELETE FROM sync_remote_publications WHERE local_root_uuid=?1 AND completed=0",
        [root.as_str()],
    )
    .map_err(storage)?;
    c.execute(
        "DELETE FROM sync_epoch_tombstones WHERE local_root_uuid=?1",
        [root.as_str()],
    )
    .map_err(storage)?;
    for table in [
        "recovery_sync_snapshot_pages",
        "recovery_sync_snapshot_resource_refs",
        "recovery_sync_snapshot_records",
        "recovery_sync_snapshot_sessions",
        "recovery_sync_snapshot_baseline_records",
        "recovery_sync_snapshot_baselines",
        "recovery_sync_replica_snapshot_pages",
        "recovery_sync_replica_snapshot_records",
        "recovery_sync_replica_snapshot_sessions",
        "recovery_sync_host_baselines",
        "recovery_sync_transfers",
        "recovery_sync_peer_cursors",
        "recovery_sync_conflicts",
        "recovery_sync_member_aliases",
        "recovery_sync_song_aliases",
        "recovery_sync_object_versions",
        "recovery_sync_commits",
        "recovery_sync_inbox",
        "recovery_sync_origin_cursors",
        "recovery_sync_peers",
        "recovery_sync_binding",
        "recovery_sync_mutations",
        "recovery_sync_outbox",
        "recovery_sync_local_origin_cursors",
        "recovery_sync_remote_resource_locations",
        "recovery_sync_remote_publication_claims",
        "recovery_sync_remote_publications",
    ] {
        c.execute(
            &format!(
                "DELETE FROM {table} WHERE recovery_id IN (SELECT recovery_id FROM sync_recovery_archives WHERE local_root_uuid=?1)"
            ),
            [root.as_str()],
        )
        .map_err(storage)?;
    }
    c.execute(
        "DELETE FROM sync_recovery_archives WHERE local_root_uuid=?1",
        [root.as_str()],
    )
    .map_err(storage)?;
    Ok(())
}

fn is_sync_protocol_state(json: &str) -> Result<bool, Error> {
    let envelope: serde_json::Value = serde_json::from_str(json).map_err(storage)?;
    let scope = envelope
        .pointer("/key/namespace/scope")
        .and_then(serde_json::Value::as_str);
    let schema = envelope
        .pointer("/payload/schema")
        .and_then(serde_json::Value::as_str);
    Ok(
        matches!(scope, Some("bound" | "local_unbound" | "legacy_evidence"))
            || schema.is_some_and(|schema| schema.starts_with("echo.sync.")),
    )
}
pub(super) fn status(
    c: &Connection,
    root: LibraryRootId,
) -> Result<LibraryProjectionStatus, Error> {
    let watermark: Option<(u64,Option<String>)> = c.query_row("SELECT commit_seq,commit_digest FROM library_projection_watermarks WHERE library_root_uuid=?1",[root.to_string()], |r| Ok((r.get(0)?,r.get(1)?))).optional().map_err(storage)?;
    let mut result = LibraryProjectionStatus::default();
    if let Some((seq, head)) = watermark {
        result.applied_library_commit_seq = seq;
        result.applied_head_digest = head;
    }
    let mut statement = c.prepare("SELECT row_kind,object_key,unresolved_reason FROM library_recovery_records WHERE library_root_uuid=?1 AND unresolved_reason IS NOT NULL ORDER BY object_key").map_err(storage)?;
    let rows = statement
        .query_map([root.to_string()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(storage)?;
    for row in rows {
        let (kind, key, reason) = row.map_err(storage)?;
        let target = if kind == "record" {
            ProjectionTarget::Record {
                object: serde_json::from_str(&key).map_err(storage)?,
            }
        } else {
            serde_json::from_str(&key).map_err(storage)?
        };
        result.unresolved.push(UnresolvedProjectionRecord {
            target,
            reason: serde_json::from_str(&reason).map_err(storage)?,
        });
    }
    Ok(result)
}
