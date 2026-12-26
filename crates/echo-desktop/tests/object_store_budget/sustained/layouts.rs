//! Sustained two-writer layout comparison: per-play publication versus the
//! default event-driven 32-play/500ms window, across same song, same-page
//! different songs and cross-shard songs.

use super::client::TcpStore;
use super::fixture::*;
use super::metrics::*;
use super::scenarios::*;
use super::wire::WireConfig;
use super::Measured;
use echo_core::application::object_store::batching::{BatchEvent, Dispatch};
use echo_core::application::object_store::incremental::Incremental;
use echo_core::domain::library::DeviceId;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::{Arc, Barrier};
use std::time::Instant;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayoutKind {
    SameSong,
    SamePage,
    CrossShard,
}

impl LayoutKind {
    const fn name(self) -> &'static str {
        match self {
            Self::SameSong => "same_song",
            Self::SamePage => "same_page",
            Self::CrossShard => "cross_shard",
        }
    }

    const fn songs(self) -> (usize, usize) {
        match self {
            Self::SameSong => (0, 0),
            Self::SamePage => (0, 1),
            Self::CrossShard => (0, 2),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PublishMode {
    PerPlay,
    Batch,
}

impl PublishMode {
    const fn name(self) -> &'static str {
        match self {
            Self::PerPlay => "per_play",
            Self::Batch => "batch",
        }
    }

    const fn per_play(self) -> bool {
        matches!(self, Self::PerPlay)
    }
}

struct SideRun {
    flushes: u64,
    sync_events: u64,
    scheduled_timers: u64,
    deadline_events: u64,
    trace: RetryTrace,
}

#[allow(clippy::too_many_arguments)] // One side of a two-writer layout run.
fn run_side(
    device: &Device,
    store: &TcpStore,
    local_song: Uuid,
    per_play: bool,
    barrier: &Barrier,
) -> Result<SideRun, String> {
    let journal = device.active_journal()?;
    let device_id = DeviceId::from_uuid(device.writer_id);
    let mut pass =
        Incremental::open(&journal, store).map_err(|error| format!("incremental open: {error}"))?;
    let mut window = batch_window(per_play);
    let mut trace = RetryTrace::default();
    let mut flushes = 0u64;
    let mut scheduled_timers = 0u64;
    let mut deadline_events = 0u64;
    let mut first_flush = true;
    for play in 1..=PLAYS_PER_SIDE {
        let saved = device
            .control
            .record_playback(
                local_song,
                Uuid::new_v4(),
                1_000_000 + play as u64,
                device_id,
            )
            .map_err(|error| format!("record playback {play}: {error}"))?;
        if !saved {
            return Err(format!("playback {play} was not saved"));
        }
        let now = std::time::Duration::from_millis(play as u64);
        match window.on_event(BatchEvent::SavedPlays(1), now) {
            Dispatch::Flush => {
                if first_flush {
                    barrier.wait();
                    first_flush = false;
                }
                pass = flush_pass(
                    pass,
                    &journal,
                    store,
                    device.installation,
                    device.writer_id,
                    device_id,
                    &mut trace,
                )
                .map_err(|error| format!("play {play}: {error}"))?;
                flushes = flushes.saturating_add(1);
            }
            Dispatch::Idle => (),
            Dispatch::Schedule(_) => scheduled_timers = scheduled_timers.saturating_add(1),
        }
    }
    let sync = window.on_event(BatchEvent::Sync, std::time::Duration::from_millis(1_001));
    if sync != Dispatch::Flush {
        return Err(format!("sync event did not flush: {sync:?}"));
    }
    let _ = flush_pass(
        pass,
        &journal,
        store,
        device.installation,
        device.writer_id,
        device_id,
        &mut trace,
    )
    .map_err(|error| format!("sync flush: {error}"))?;
    if window.on_event(
        BatchEvent::Deadline,
        std::time::Duration::from_millis(1_002),
    ) == Dispatch::Flush
    {
        deadline_events = deadline_events.saturating_add(1);
    }
    Ok(SideRun {
        flushes,
        sync_events: 1,
        scheduled_timers,
        deadline_events,
        trace,
    })
}

fn prefixed_slots(side: &str, slots: &BTreeMap<(String, u8), u64>) -> BTreeMap<String, u64> {
    slots
        .iter()
        .map(|((kind, slot), count)| (format!("{side}:{kind}:{slot}"), *count))
        .collect()
}

#[derive(Clone, Debug, Serialize)]
#[allow(clippy::struct_excessive_bools)] // Independent report facts, not combinable modes.
pub struct LayoutCombo {
    pub layout: String,
    pub mode: String,
    pub plays_per_side: usize,
    pub group_total_plays: u64,
    pub wall_ms: u64,
    pub same_slot: bool,
    pub slot_a: u8,
    pub slot_b: u8,
    pub writer_a: String,
    pub writer_b: String,
    pub root_writes: u64,
    pub root_writes_ok: u64,
    pub root_writes_changed: u64,
    pub root_write_bytes: u64,
    pub page_gets: u64,
    pub page_get_bytes: u64,
    pub page_puts: u64,
    pub page_put_bytes: u64,
    pub total_requests: u64,
    pub content_requests: u64,
    pub content_upload_bytes: u64,
    pub content_open_bytes: u64,
    pub retries: u64,
    pub conflict_recoveries: u64,
    pub lost_response_recoveries: u64,
    pub retry_requests: u64,
    pub retry_read_bytes: u64,
    pub retry_write_bytes: u64,
    pub retry_page_reads: BTreeMap<String, u64>,
    pub retry_page_writes: BTreeMap<String, u64>,
    pub same_page_conflict: bool,
    pub same_page_retry_own_slot_reads: u64,
    pub same_page_explanation: String,
    pub page_write_slots: BTreeMap<String, u64>,
    pub page_read_slots: BTreeMap<String, u64>,
    pub receipts_before: BTreeMap<String, u64>,
    pub receipts_after: BTreeMap<String, u64>,
    pub head_bytes_before: usize,
    pub head_bytes_after: usize,
    pub catalog_records: usize,
    pub stats_records: usize,
    pub stats_pages: usize,
    pub object_counts: ObjectCounts,
    pub flushes: u64,
    pub sync_events: u64,
    pub scheduled_timers: u64,
    pub deadline_events: u64,
    pub final_pending: bool,
    pub final_frozen: bool,
    pub final_remaining: usize,
    pub per_writer_counts: BTreeMap<String, BTreeMap<String, u64>>,
    pub song_totals: BTreeMap<String, u64>,
    pub stats_consistent: bool,
    pub catalog_consistent: bool,
    pub zero_audio_transfer: bool,
    #[serde(flatten)]
    pub measured: Measured,
}

pub struct LayoutsOutcome {
    pub combos: Vec<LayoutCombo>,
    pub measured: Vec<Measured>,
    pub checks: Vec<Check>,
    pub per_device_split: serde_json::Value,
}

#[allow(clippy::too_many_lines)] // One complete layout/mode combination and its assertions.
fn run_combo(
    admin: &Arc<TcpStore>,
    tag_base: u128,
    audio_bytes: usize,
    layout: LayoutKind,
    mode: PublishMode,
) -> Result<(LayoutCombo, Measured), String> {
    admin
        .clear()
        .map_err(|error| format!("clear combo: {error:?}"))?;
    let fixture = build_fixture(admin, tag_base, audio_bytes)?;
    let head_before = head_info(admin)?;
    let (song_a, song_b) = layout.songs();
    let store_a = admin.fork()?;
    let store_b = admin.fork()?;
    admin
        .reset()
        .map_err(|error| format!("reset combo: {error:?}"))?;
    admin
        .configure(&WireConfig {
            publish_barrier: Some(2),
            ..WireConfig::default()
        })
        .map_err(|error| format!("configure combo: {error:?}"))?;
    fixture.reset_measured_stats();
    let rusage_before = rusage()?;
    let server_before = admin
        .server_stats()
        .map_err(|error| format!("server before: {error:?}"))?;
    let started = Instant::now();
    let barrier = Barrier::new(2);
    let local_a = fixture.a_local(song_a);
    let local_b = fixture.b_local(song_b);
    let (side_a, side_b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| run_side(&fixture.a, &store_a, local_a, mode.per_play(), &barrier));
        let b = scope.spawn(|| run_side(&fixture.b, &store_b, local_b, mode.per_play(), &barrier));
        let a = a
            .join()
            .map_err(|_| "writer A thread panicked".to_owned())?;
        let b = b
            .join()
            .map_err(|_| "writer B thread panicked".to_owned())?;
        Ok::<_, String>((a?, b?))
    })?;
    let mut settle_trace = RetryTrace::default();
    settle_pair(
        &fixture.a,
        &fixture.b,
        &store_a,
        &store_b,
        admin.as_ref(),
        &mut settle_trace,
    )?;
    let client_stats_a = store_a.stats();
    let client_stats_b = store_b.stats();
    let admin_stats = admin.stats();
    let client_stats = add_stats(&add_stats(&client_stats_a, &client_stats_b), &admin_stats);
    let server_after = admin
        .server_stats()
        .map_err(|error| format!("server after: {error:?}"))?;
    let server_stats = stats_delta(&server_before.stats, &server_after.stats);
    let client_rusage = Rusage::between(rusage_before, rusage()?);
    let server_rusage = Rusage::between(server_before.process_rusage, server_after.process_rusage);
    let file_stats = add_file_stats(&fixture.a.files.stats(), &fixture.b.files.stats());
    let control_stats = add_control_stats(&fixture.a.control.stats(), &fixture.b.control.stats());
    let wall_ms = elapsed_ms(started);
    let page_write_slots = {
        let mut map = prefixed_slots("A", &store_a.page_write_slots());
        map.extend(prefixed_slots("B", &store_b.page_write_slots()));
        map
    };
    let page_read_slots = {
        let mut map = prefixed_slots("A", &store_a.page_read_slots());
        map.extend(prefixed_slots("B", &store_b.page_read_slots()));
        map
    };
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

    let slot_a = fixture.slot(song_a);
    let slot_b = fixture.slot(song_b);
    let same_slot = slot_a == slot_b;
    let own_a = side_a
        .trace
        .retry_page_reads
        .get(&format!("Statistics:{slot_a}"))
        .copied()
        .unwrap_or(0);
    let own_b = side_b
        .trace
        .retry_page_reads
        .get(&format!("Statistics:{slot_b}"))
        .copied()
        .unwrap_or(0);
    let same_page_conflict = same_slot && (own_a > 0 || own_b > 0);
    let same_page_explanation = if same_slot {
        format!(
            "both writers' statistics keys hash to page slot {slot_a}; after root contention both sides read/rewrite the same statistics page slot (own-slot retry reads A={own_a}, B={own_b})"
        )
    } else {
        format!(
            "statistics keys hash to different slots (A={slot_a}, B={slot_b}); there is no same-page conflict, and retry reads of a writer's own slot A={own_a}, B={own_b} come only from its own page refresh"
        )
    };
    let mut trace = RetryTrace::default();
    trace.add(&side_a.trace);
    trace.add(&side_b.trace);
    trace.add(&settle_trace);
    let writer_a = fixture.a.writer_id.to_string();
    let writer_b = fixture.b.writer_id.to_string();
    let mut expected: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    match layout {
        LayoutKind::SameSong => {
            expected
                .entry(fixture.shared(0).to_string())
                .or_default()
                .insert(writer_a.clone(), 1_000);
            expected
                .entry(fixture.shared(0).to_string())
                .or_default()
                .insert(writer_b.clone(), 1_000);
        }
        LayoutKind::SamePage => {
            expected
                .entry(fixture.shared(0).to_string())
                .or_default()
                .insert(writer_a.clone(), 1_000);
            expected
                .entry(fixture.shared(1).to_string())
                .or_default()
                .insert(writer_b.clone(), 1_000);
        }
        LayoutKind::CrossShard => {
            expected
                .entry(fixture.shared(0).to_string())
                .or_default()
                .insert(writer_a.clone(), 1_000);
            expected
                .entry(fixture.shared(2).to_string())
                .or_default()
                .insert(writer_b.clone(), 1_000);
        }
    }
    let stats_consistent = facts.stats_counters == expected;
    let mut song_totals = BTreeMap::new();
    for (song, counters) in &facts.stats_counters {
        song_totals.insert(song.clone(), counters.values().copied().sum::<u64>());
    }
    let group_total: u64 = song_totals.values().copied().sum();
    let mut expected_resources: Vec<(String, u64, String)> = fixture
        .songs
        .iter()
        .map(|song| {
            (
                song.digest.to_string(),
                song.byte_len,
                song.shared.to_string(),
            )
        })
        .collect();
    expected_resources.sort_by(|left, right| left.0.cmp(&right.0));
    let mut actual_resources: Vec<(String, u64, String)> = facts
        .resource_rows
        .iter()
        .map(|row| {
            (
                row.digest.clone(),
                row.byte_len,
                row.songs.first().cloned().unwrap_or_default(),
            )
        })
        .collect();
    actual_resources.sort_by(|left, right| left.0.cmp(&right.0));
    let catalog_consistent = facts.summary.songs == SONG_COUNT
        && facts.summary.audio_resources == SONG_COUNT
        && facts.summary.unique_audio_digests == SONG_COUNT
        && facts.summary.resources_single_song == SONG_COUNT
        && facts.summary.resource_songs_max == 1
        && facts.summary.audio_resource_bytes
            == u64::try_from(SONG_COUNT * audio_bytes).unwrap_or(u64::MAX)
        && facts.resource_rows.iter().all(|row| row.songs.len() == 1)
        && actual_resources == expected_resources
        && facts.song_ids == {
            let mut ids: Vec<String> = fixture
                .songs
                .iter()
                .map(|song| song.shared.to_string())
                .collect();
            ids.sort();
            ids
        };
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
    let measured = Measured {
        client_stats,
        server_stats,
        client_rusage,
        server_window_rusage: server_rusage,
        server_process_rusage: server_after.process_rusage,
        file_stats,
        control_stats,
    };
    let combo = LayoutCombo {
        layout: layout.name().to_owned(),
        mode: mode.name().to_owned(),
        plays_per_side: PLAYS_PER_SIDE,
        group_total_plays: group_total,
        wall_ms,
        same_slot,
        slot_a,
        slot_b,
        writer_a,
        writer_b,
        root_writes: measured.server_stats.root_writes,
        root_writes_ok: measured.server_stats.root_writes_ok,
        root_writes_changed: measured.server_stats.root_writes_changed,
        root_write_bytes: measured.server_stats.root_write_bytes,
        page_gets: measured.server_stats.page_gets,
        page_get_bytes: measured.server_stats.page_get_bytes,
        page_puts: measured.server_stats.page_puts,
        page_put_bytes: measured.server_stats.page_put_bytes,
        total_requests: measured.server_stats.total_requests,
        content_requests: measured.server_stats.content_requests(),
        content_upload_bytes: measured.server_stats.content_upload_bytes,
        content_open_bytes: measured.server_stats.content_open_bytes,
        retries: trace.events,
        conflict_recoveries: trace.conflict_recoveries,
        lost_response_recoveries: trace.lost_response_recoveries,
        retry_requests: trace.retry_requests,
        retry_read_bytes: trace.retry_read_bytes,
        retry_write_bytes: trace.retry_write_bytes,
        retry_page_reads: trace.retry_page_reads,
        retry_page_writes: trace.retry_page_writes,
        same_page_conflict,
        same_page_retry_own_slot_reads: own_a + own_b,
        same_page_explanation,
        page_write_slots,
        page_read_slots,
        receipts_before: head_before.receipts.clone(),
        receipts_after: head_after.receipts.clone(),
        head_bytes_before: head_before.head_bytes,
        head_bytes_after: head_after.head_bytes,
        catalog_records: facts.records,
        stats_records: facts.stats_records,
        stats_pages: facts.stats_pages,
        object_counts,
        flushes: side_a.flushes + side_b.flushes,
        sync_events: side_a.sync_events + side_b.sync_events,
        scheduled_timers: side_a.scheduled_timers + side_b.scheduled_timers,
        deadline_events: side_a.deadline_events + side_b.deadline_events,
        final_pending,
        final_frozen,
        final_remaining,
        per_writer_counts: facts.stats_counters,
        song_totals,
        stats_consistent,
        catalog_consistent,
        zero_audio_transfer,
        measured: measured.clone(),
    };
    Ok((combo, measured))
}

#[allow(clippy::too_many_lines, clippy::cast_precision_loss)] // One layouts x modes report matrix; request ratio is report-only.
pub fn run_layouts(
    admin: &Arc<TcpStore>,
    tag_base: u128,
    audio_bytes: usize,
) -> Result<LayoutsOutcome, String> {
    let layouts = [
        LayoutKind::SameSong,
        LayoutKind::SamePage,
        LayoutKind::CrossShard,
    ];
    let modes = [PublishMode::PerPlay, PublishMode::Batch];
    let mut combos = Vec::new();
    let mut measured = Vec::new();
    let mut index = 0u128;
    for layout in layouts {
        for mode in modes {
            let (combo, run) = run_combo(
                admin,
                tag_base + index * 0x1_0000,
                audio_bytes,
                layout,
                mode,
            )?;
            combos.push(combo);
            measured.push(run);
            index += 1;
        }
    }
    let mut checks = Checks::new();
    for combo in &combos {
        let label = format!("{}.{}", combo.layout, combo.mode);
        checks.eq_u64(
            &format!("{label}.group_total_plays"),
            2_000,
            combo.group_total_plays,
        );
        checks.eq_bool(
            &format!("{label}.stats_consistent"),
            true,
            combo.stats_consistent,
        );
        checks.eq_bool(
            &format!("{label}.catalog_consistent"),
            true,
            combo.catalog_consistent,
        );
        checks.eq_bool(
            &format!("{label}.zero_audio_transfer"),
            true,
            combo.zero_audio_transfer,
        );
        checks.eq_u64(
            &format!("{label}.content_requests"),
            0,
            combo.content_requests,
        );
        checks.eq_u64(
            &format!("{label}.scheduled_timers"),
            0,
            combo.scheduled_timers,
        );
        checks.eq_u64(
            &format!("{label}.deadline_events"),
            0,
            combo.deadline_events,
        );
        checks.eq_u64(&format!("{label}.sync_events"), 2, combo.sync_events);
        checks.eq_bool(
            &format!("{label}.final_pending"),
            false,
            combo.final_pending,
        );
        checks.eq_bool(&format!("{label}.final_frozen"), false, combo.final_frozen);
        checks.eq_usize(
            &format!("{label}.final_remaining"),
            0,
            combo.final_remaining,
        );
        checks.ge_u64(
            &format!("{label}.root_writes_changed"),
            1,
            combo.root_writes_changed,
        );
        checks.ge_u64(&format!("{label}.retries"), 1, combo.retries);
        checks.eq_usize(
            &format!("{label}.receipts_after"),
            2,
            combo.receipts_after.len(),
        );
        let expected_stats_records = if combo.layout == "same_song" { 1 } else { 2 };
        checks.eq_usize(
            &format!("{label}.stats_records"),
            expected_stats_records,
            combo.stats_records,
        );
        if combo.mode == "per_play" {
            checks.eq_u64(
                &format!("{label}.root_writes_ok"),
                2_000,
                combo.root_writes_ok,
            );
        } else {
            checks.eq_u64(&format!("{label}.root_writes_ok"), 64, combo.root_writes_ok);
        }
        if combo.layout == "same_page" {
            checks.eq_bool(
                &format!("{label}.same_page_conflict"),
                true,
                combo.same_page_conflict,
            );
            checks.ge_u64(
                &format!("{label}.same_page_retry_own_slot_reads"),
                1,
                combo.same_page_retry_own_slot_reads,
            );
            checks.eq_u64(&format!("{label}.stats_pages"), 1, combo.stats_pages as u64);
        } else if combo.layout == "same_song" {
            checks.eq_bool(
                &format!("{label}.same_page_conflict"),
                true,
                combo.same_page_conflict,
            );
            checks.eq_u64(&format!("{label}.stats_pages"), 1, combo.stats_pages as u64);
        } else {
            checks.eq_bool(
                &format!("{label}.same_page_conflict"),
                false,
                combo.same_page_conflict,
            );
            checks.eq_u64(&format!("{label}.stats_pages"), 2, combo.stats_pages as u64);
        }
    }
    let mut batch_reduction = serde_json::Map::new();
    for layout in ["same_song", "same_page", "cross_shard"] {
        let per_play = combos
            .iter()
            .find(|combo| combo.layout == layout && combo.mode == "per_play")
            .ok_or_else(|| format!("missing per-play combo for {layout}"))?;
        let batch = combos
            .iter()
            .find(|combo| combo.layout == layout && combo.mode == "batch")
            .ok_or_else(|| format!("missing batch combo for {layout}"))?;
        let label = format!("{layout}.batch_reduces");
        checks.check(
            &format!("{label}.root_writes_ok"),
            batch.root_writes_ok < per_play.root_writes_ok,
            format!("<{}", per_play.root_writes_ok),
            batch.root_writes_ok.to_string(),
        );
        checks.check(
            &format!("{label}.root_writes"),
            batch.root_writes < per_play.root_writes,
            format!("<{}", per_play.root_writes),
            batch.root_writes.to_string(),
        );
        checks.check(
            &format!("{label}.root_write_bytes"),
            batch.root_write_bytes < per_play.root_write_bytes,
            format!("<{}", per_play.root_write_bytes),
            batch.root_write_bytes.to_string(),
        );
        checks.check(
            &format!("{label}.page_put_bytes"),
            batch.page_put_bytes < per_play.page_put_bytes,
            format!("<{}", per_play.page_put_bytes),
            batch.page_put_bytes.to_string(),
        );
        checks.check(
            &format!("{label}.page_puts"),
            batch.page_puts < per_play.page_puts,
            format!("<{}", per_play.page_puts),
            batch.page_puts.to_string(),
        );
        checks.check(
            &format!("{label}.total_requests"),
            batch.total_requests < per_play.total_requests,
            format!("<{}", per_play.total_requests),
            batch.total_requests.to_string(),
        );
        let per_play_batch_id: u64 = per_play.receipts_after.values().copied().sum();
        let batch_batch_id: u64 = batch.receipts_after.values().copied().sum();
        checks.check(
            &format!("{label}.receipt_batch_ids"),
            batch_batch_id < per_play_batch_id,
            format!("<{per_play_batch_id}"),
            batch_batch_id.to_string(),
        );
        batch_reduction.insert(
            layout.to_owned(),
            serde_json::json!({
                "per_play": {
                    "root_writes_ok": per_play.root_writes_ok,
                    "root_writes": per_play.root_writes,
                    "root_write_bytes": per_play.root_write_bytes,
                    "page_put_bytes": per_play.page_put_bytes,
                    "page_puts": per_play.page_puts,
                    "total_requests": per_play.total_requests,
                    "retries": per_play.retries,
                    "retry_read_bytes": per_play.retry_read_bytes,
                    "retry_write_bytes": per_play.retry_write_bytes,
                },
                "batch": {
                    "root_writes_ok": batch.root_writes_ok,
                    "root_writes": batch.root_writes,
                    "root_write_bytes": batch.root_write_bytes,
                    "page_put_bytes": batch.page_put_bytes,
                    "page_puts": batch.page_puts,
                    "total_requests": batch.total_requests,
                    "retries": batch.retries,
                    "retry_read_bytes": batch.retry_read_bytes,
                    "retry_write_bytes": batch.retry_write_bytes,
                },
            }),
        );
    }
    let same_page = combos
        .iter()
        .find(|combo| combo.layout == "same_page" && combo.mode == "batch")
        .cloned();
    let cross = combos
        .iter()
        .find(|combo| combo.layout == "cross_shard" && combo.mode == "batch")
        .cloned();
    let per_play_total_requests: u64 = combos
        .iter()
        .filter(|combo| combo.mode == "per_play")
        .map(|combo| combo.total_requests)
        .sum();
    let batch_total_requests: u64 = combos
        .iter()
        .filter(|combo| combo.mode == "batch")
        .map(|combo| combo.total_requests)
        .sum();
    let per_device_split = serde_json::json!({
        "conclusion": "keep the v1 per-song statistics record with per-writer counter buckets; splitting statistics per device is not worth further evaluation for v1",
        "worth_further_evaluation": false,
        "v1_model_changed": false,
        "evidence": {
            "same_page_conflict_observed": same_page.as_ref().is_some_and(|combo| combo.same_page_conflict),
            "same_page_retry_events": same_page.as_ref().map_or(0, |combo| combo.retries),
            "same_page_retry_extra_read_bytes": same_page.as_ref().map_or(0, |combo| combo.retry_read_bytes),
            "same_page_retry_extra_write_bytes": same_page.as_ref().map_or(0, |combo| combo.retry_write_bytes),
            "same_page_root_writes_changed": same_page.as_ref().map_or(0, |combo| combo.root_writes_changed),
            "cross_shard_same_page_conflict": cross.as_ref().is_some_and(|combo| combo.same_page_conflict),
            "per_play_total_requests_all_layouts": per_play_total_requests,
            "batch_total_requests_all_layouts": batch_total_requests,
            "batch_request_reduction_ratio": if per_play_total_requests == 0 { 0.0 } else { (per_play_total_requests.saturating_sub(batch_total_requests) as f64) / (per_play_total_requests as f64) },
            "batch_reduction_by_layout": batch_reduction,
            "rationale": "Same-page retries are bounded to the first contended flush in this fixture and batching cuts root commits, page rewrites and total requests sharply. Splitting statistics by device would multiply statistics records/pages and require cross-device aggregation while root-head contention remains; the per-writer counter buckets already preserve per-device counts and sum to the shared total.",
        },
    });
    Ok(LayoutsOutcome {
        combos,
        measured,
        checks: checks.finish()?,
        per_device_split,
    })
}
