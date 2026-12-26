//! Repeated disconnect/reconnect and lost-confirm recovery for two writers.
//! Local playback commits continue while offline; flushes are deferred and
//! drained on reconnect. One publish response per writer is dropped after the
//! server applied it so recovery must confirm the terminal receipt without
//! duplicating the play count.

use super::client::TcpStore;
use super::fixture::*;
use super::metrics::*;
use super::scenarios::*;
use super::Measured;
use echo_core::application::object_store::batching::{BatchEvent, Dispatch};
use echo_core::application::object_store::incremental::Incremental;
use echo_core::domain::library::DeviceId;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

struct DisconnectScript {
    cycles: &'static [(u64, u64)],
    drop_publish_at: u64,
}

struct SideRun {
    side: &'static str,
    disconnects: u64,
    reconnects: u64,
    offline_plays: u64,
    deferred_flushes: u64,
    reconnect_flushes: u64,
    flushes: u64,
    sync_events: u64,
    scheduled_timers: u64,
    deadline_events: u64,
    trace: RetryTrace,
    final_pending: bool,
    final_frozen: bool,
    final_remaining: usize,
    local_count: u64,
}

impl Serialize for SideRun {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut state = serializer.serialize_struct("DisconnectSideRun", 16)?;
        state.serialize_field("side", self.side)?;
        state.serialize_field("disconnects", &self.disconnects)?;
        state.serialize_field("reconnects", &self.reconnects)?;
        state.serialize_field("offline_plays", &self.offline_plays)?;
        state.serialize_field("deferred_flushes", &self.deferred_flushes)?;
        state.serialize_field("reconnect_flushes", &self.reconnect_flushes)?;
        state.serialize_field("flushes", &self.flushes)?;
        state.serialize_field("sync_events", &self.sync_events)?;
        state.serialize_field("scheduled_timers", &self.scheduled_timers)?;
        state.serialize_field("deadline_events", &self.deadline_events)?;
        state.serialize_field("trace", &self.trace)?;
        state.serialize_field("final_pending", &self.final_pending)?;
        state.serialize_field("final_frozen", &self.final_frozen)?;
        state.serialize_field("final_remaining", &self.final_remaining)?;
        state.serialize_field("local_count", &self.local_count)?;
        state.end()
    }
}

fn local_play_count(device: &Device, local_song: Uuid) -> u64 {
    u64::try_from(device.control.playback_event_count(local_song)).unwrap_or(u64::MAX)
}

#[allow(clippy::too_many_lines)] // One scripted side with disconnect windows and lost confirmation.
fn run_side(
    admin: &TcpStore,
    device: &Device,
    store: &TcpStore,
    local_song: Uuid,
    side: &'static str,
    script: &DisconnectScript,
) -> Result<SideRun, String> {
    let journal = device.active_journal()?;
    let device_id = DeviceId::from_uuid(device.writer_id);
    let mut pass =
        Incremental::open(&journal, store).map_err(|error| format!("disconnect open: {error}"))?;
    let mut window = batch_window(false);
    let mut trace = RetryTrace::default();
    let mut disconnects = 0u64;
    let mut reconnects = 0u64;
    let mut offline_plays = 0u64;
    let mut deferred_flushes = 0u64;
    let mut reconnect_flushes = 0u64;
    let mut flushes = 0u64;
    let mut scheduled_timers = 0u64;
    let mut deadline_events = 0u64;
    let mut offline = false;
    for play in 1..=PLAYS_PER_SIDE as u64 {
        let starts_offline = script
            .cycles
            .iter()
            .any(|(disconnect_at, _)| *disconnect_at == play);
        if starts_offline {
            store.disconnect();
            offline = true;
            disconnects = disconnects.saturating_add(1);
        }
        if offline {
            offline_plays = offline_plays.saturating_add(1);
        }
        let saved = device
            .control
            .record_playback(local_song, Uuid::new_v4(), 2_000_000 + play, device_id)
            .map_err(|error| format!("{side} record playback {play}: {error}"))?;
        if !saved {
            return Err(format!("{side} playback {play} was not saved"));
        }
        let now = std::time::Duration::from_millis(play);
        let dispatch = window.on_event(BatchEvent::SavedPlays(1), now);
        if matches!(dispatch, Dispatch::Schedule(_)) {
            scheduled_timers = scheduled_timers.saturating_add(1);
        }
        let reconnect_at = script
            .cycles
            .iter()
            .find(|(_, reconnect_at)| *reconnect_at == play)
            .map(|(_, reconnect_at)| *reconnect_at);
        let did_reconnect_flush = if offline && reconnect_at == Some(play) {
            store
                .reconnect()
                .map_err(|error| format!("{side} reconnect at {play}: {error:?}"))?;
            offline = false;
            reconnects = reconnects.saturating_add(1);
            if script.drop_publish_at == play {
                admin
                    .arm_drop_publish(1)
                    .map_err(|error| format!("{side} arm drop: {error:?}"))?;
            }
            pass = flush_pass(
                pass,
                &journal,
                store,
                device.installation,
                device.writer_id,
                device_id,
                &mut trace,
            )?;
            reconnect_flushes = reconnect_flushes.saturating_add(1);
            true
        } else {
            false
        };
        if dispatch == Dispatch::Flush && !did_reconnect_flush {
            if offline {
                deferred_flushes = deferred_flushes.saturating_add(1);
            } else {
                if script.drop_publish_at == play {
                    admin
                        .arm_drop_publish(1)
                        .map_err(|error| format!("{side} arm drop: {error:?}"))?;
                }
                pass = flush_pass(
                    pass,
                    &journal,
                    store,
                    device.installation,
                    device.writer_id,
                    device_id,
                    &mut trace,
                )?;
                flushes = flushes.saturating_add(1);
            }
        }
    }
    if offline {
        store
            .reconnect()
            .map_err(|error| format!("{side} final reconnect: {error:?}"))?;
        reconnects = reconnects.saturating_add(1);
    }
    let sync = window.on_event(BatchEvent::Sync, std::time::Duration::from_millis(1_001));
    if sync != Dispatch::Flush {
        return Err(format!("{side} sync did not flush: {sync:?}"));
    }
    pass = flush_pass(
        pass,
        &journal,
        store,
        device.installation,
        device.writer_id,
        device_id,
        &mut trace,
    )?;
    if window.on_event(
        BatchEvent::Deadline,
        std::time::Duration::from_millis(1_002),
    ) == Dispatch::Flush
    {
        deadline_events = deadline_events.saturating_add(1);
    }
    let final_pending = pass.has_pending();
    let final_frozen = pass.state().writer.frozen().is_some();
    let final_remaining = pass.remaining();
    let local_count = local_play_count(device, local_song);
    Ok(SideRun {
        side,
        disconnects,
        reconnects,
        offline_plays,
        deferred_flushes,
        reconnect_flushes,
        flushes,
        sync_events: 1,
        scheduled_timers,
        deadline_events,
        trace,
        final_pending,
        final_frozen,
        final_remaining,
        local_count,
    })
}

pub struct DisconnectOutcome {
    pub details: serde_json::Value,
    pub measured: Measured,
    pub checks: Vec<Check>,
}

#[allow(clippy::too_many_lines)] // One complete disconnect/reconnect scenario with assertions.
pub fn run_disconnect(
    admin: &Arc<TcpStore>,
    tag_base: u128,
    audio_bytes: usize,
) -> Result<DisconnectOutcome, String> {
    admin
        .clear()
        .map_err(|error| format!("clear disconnect: {error:?}"))?;
    let fixture = build_fixture(admin, tag_base, audio_bytes)?;
    let head_before = head_info(admin)?;
    let store_a = admin.fork()?;
    let store_b = admin.fork()?;
    admin
        .reset()
        .map_err(|error| format!("reset disconnect: {error:?}"))?;
    fixture.reset_measured_stats();
    let rusage_before = rusage()?;
    let server_before = admin
        .server_stats()
        .map_err(|error| format!("server before: {error:?}"))?;
    let started = Instant::now();
    let script_a = DisconnectScript {
        cycles: &[(65, 160), (481, 544)],
        drop_publish_at: 320,
    };
    let script_b = DisconnectScript {
        cycles: &[(401, 520), (801, 880)],
        drop_publish_at: 704,
    };
    let side_a = run_side(
        admin,
        &fixture.a,
        &store_a,
        fixture.a_local(0),
        "a",
        &script_a,
    )?;
    let side_b = run_side(
        admin,
        &fixture.b,
        &store_b,
        fixture.b_local(0),
        "b",
        &script_b,
    )?;
    let mut settle_trace = RetryTrace::default();
    settle_pair(
        &fixture.a,
        &fixture.b,
        &store_a,
        &store_b,
        admin.as_ref(),
        &mut settle_trace,
    )?;
    let client_stats = add_stats(
        &add_stats(&store_a.stats(), &store_b.stats()),
        &admin.stats(),
    );
    let server_after = admin
        .server_stats()
        .map_err(|error| format!("server after: {error:?}"))?;
    let server_stats = stats_delta(&server_before.stats, &server_after.stats);
    let client_rusage = Rusage::between(rusage_before, rusage()?);
    let server_rusage = Rusage::between(server_before.process_rusage, server_after.process_rusage);
    let file_stats = add_file_stats(&fixture.a.files.stats(), &fixture.b.files.stats());
    let control_stats = add_control_stats(&fixture.a.control.stats(), &fixture.b.control.stats());
    let wall_ms = elapsed_ms(started);
    let object_counts = server_after.object_counts.clone();

    admin
        .reset()
        .map_err(|error| format!("reset verification: {error:?}"))?;
    let head_after = head_info(admin)?;
    let facts = catalog_facts(admin)?;
    let journal_a = fixture.a.active_journal()?;
    let journal_b = fixture.b.active_journal()?;
    let open_a = Incremental::open(&journal_a, admin.as_ref())
        .map_err(|error| format!("verify open A: {error}"))?;
    let open_b = Incremental::open(&journal_b, admin.as_ref())
        .map_err(|error| format!("verify open B: {error}"))?;
    let final_pending = open_a.has_pending() || open_b.has_pending();
    let final_frozen =
        open_a.state().writer.frozen().is_some() || open_b.state().writer.frozen().is_some();
    let final_remaining = open_a.remaining() + open_b.remaining();

    let writer_a = fixture.a.writer_id.to_string();
    let writer_b = fixture.b.writer_id.to_string();
    let song = fixture.shared(0).to_string();
    let mut expected = BTreeMap::new();
    let mut counters = BTreeMap::new();
    counters.insert(writer_a.clone(), 1_000);
    counters.insert(writer_b.clone(), 1_000);
    expected.insert(song, counters);
    let stats_consistent = facts.stats_counters == expected;
    let group_total: u64 = facts
        .stats_counters
        .values()
        .flat_map(BTreeMap::values)
        .sum();
    let zero_audio_transfer = server_stats.content_requests() == 0
        && server_stats.content_upload_bytes == 0
        && server_stats.content_open_bytes == 0
        && client_stats.content_requests() == 0
        && client_stats.content_upload_bytes == 0
        && client_stats.content_open_bytes == 0
        && file_stats.original_opens == 0
        && file_stats.original_read_bytes == 0
        && file_stats.download_stage_bytes == 0
        && file_stats.download_publish_count == 0;
    let lost_response_recoveries =
        side_a.trace.lost_response_recoveries + side_b.trace.lost_response_recoveries;
    let mut trace = RetryTrace::default();
    trace.add(&side_a.trace);
    trace.add(&side_b.trace);
    trace.add(&settle_trace);
    let measured = Measured {
        client_stats,
        server_stats,
        client_rusage,
        server_window_rusage: server_rusage,
        server_process_rusage: server_after.process_rusage,
        file_stats,
        control_stats,
    };
    let mut checks = Checks::new();
    checks.eq_u64("disconnect.group_total_plays", 2_000, group_total);
    checks.eq_bool("disconnect.stats_consistent", true, stats_consistent);
    checks.eq_bool("disconnect.zero_audio_transfer", true, zero_audio_transfer);
    checks.eq_u64(
        "disconnect.content_requests",
        0,
        measured.server_stats.content_requests(),
    );
    checks.eq_u64("disconnect.local_count_a", 1_000, side_a.local_count);
    checks.eq_u64("disconnect.local_count_b", 1_000, side_b.local_count);
    checks.ge_u64("disconnect.disconnects_a", 2, side_a.disconnects);
    checks.ge_u64("disconnect.disconnects_b", 2, side_b.disconnects);
    checks.ge_u64("disconnect.reconnects_a", 2, side_a.reconnects);
    checks.ge_u64("disconnect.reconnects_b", 2, side_b.reconnects);
    checks.ge_u64(
        "disconnect.offline_plays",
        1,
        side_a.offline_plays + side_b.offline_plays,
    );
    checks.ge_u64(
        "disconnect.deferred_flushes",
        1,
        side_a.deferred_flushes + side_b.deferred_flushes,
    );
    checks.eq_u64(
        "disconnect.lost_response_recoveries",
        2,
        lost_response_recoveries,
    );
    checks.eq_u64(
        "disconnect.scheduled_timers",
        0,
        side_a.scheduled_timers + side_b.scheduled_timers,
    );
    checks.eq_u64(
        "disconnect.deadline_events",
        0,
        side_a.deadline_events + side_b.deadline_events,
    );
    checks.eq_u64(
        "disconnect.sync_events",
        2,
        side_a.sync_events + side_b.sync_events,
    );
    checks.eq_u64(
        "disconnect.root_writes_changed",
        0,
        measured.server_stats.root_writes_changed,
    );
    checks.ge_u64(
        "disconnect.root_writes_ok",
        2,
        measured.server_stats.root_writes_ok,
    );
    checks.eq_bool("disconnect.final_pending", false, final_pending);
    checks.eq_bool("disconnect.final_frozen", false, final_frozen);
    checks.eq_usize("disconnect.final_remaining", 0, final_remaining);
    checks.eq_usize("disconnect.receipts_after", 2, head_after.receipts.len());
    checks.eq_bool(
        "disconnect.receipt_a_present",
        true,
        head_after.receipts.contains_key(&writer_a),
    );
    checks.eq_bool(
        "disconnect.receipt_b_present",
        true,
        head_after.receipts.contains_key(&writer_b),
    );
    checks.eq_usize("disconnect.catalog_songs", SONG_COUNT, facts.summary.songs);
    checks.eq_usize(
        "disconnect.catalog_resources",
        SONG_COUNT,
        facts.summary.audio_resources,
    );
    let checks = checks.finish()?;
    let details = serde_json::json!({
        "fixture": fixture_scale(audio_bytes),
        "wall_ms": wall_ms,
        "sides": [&side_a, &side_b],
        "total_plays": group_total,
        "per_writer_counts": facts.stats_counters,
        "local_counts": {
            "a": side_a.local_count,
            "b": side_b.local_count,
        },
        "receipts_before": &head_before.receipts,
        "receipts_after": &head_after.receipts,
        "head_before": head_before,
        "head_after": head_after,
        "disconnects": side_a.disconnects + side_b.disconnects,
        "reconnects": side_a.reconnects + side_b.reconnects,
        "offline_plays": side_a.offline_plays + side_b.offline_plays,
        "deferred_flushes": side_a.deferred_flushes + side_b.deferred_flushes,
        "reconnect_flushes": side_a.reconnect_flushes + side_b.reconnect_flushes,
        "lost_response_recoveries": lost_response_recoveries,
        "conflict_recoveries": trace.conflict_recoveries,
        "retries": trace.events,
        "retry_requests": trace.retry_requests,
        "retry_read_bytes": trace.retry_read_bytes,
        "retry_write_bytes": trace.retry_write_bytes,
        "root_writes_ok": measured.server_stats.root_writes_ok,
        "root_writes_changed": measured.server_stats.root_writes_changed,
        "root_writes": measured.server_stats.root_writes,
        "total_requests": measured.server_stats.total_requests,
        "stats_consistent": stats_consistent,
        "zero_audio_transfer": zero_audio_transfer,
        "final_pending": final_pending,
        "final_frozen": final_frozen,
        "final_remaining": final_remaining,
        "object_counts": object_counts,
        "scheduled_timers": side_a.scheduled_timers + side_b.scheduled_timers,
        "deadline_events": side_a.deadline_events + side_b.deadline_events,
        "sync_events": side_a.sync_events + side_b.sync_events,
    });
    Ok(DisconnectOutcome {
        details,
        measured,
        checks,
    })
}
