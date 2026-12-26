function runOf(scenarios, name) {
  return scenarios[name]?.runs ?? [];
}

function comboMap(run) {
  const map = new Map();
  for (const combo of run.details?.layouts?.combos ?? []) {
    map.set(`${combo.layout}:${combo.mode}`, combo);
  }
  return map;
}

function sumWriterCounts(combo, writerId) {
  const row = combo.per_writer_counts ?? {};
  let total = 0;
  for (const counters of Object.values(row)) {
    total += counters[writerId] ?? 0;
  }
  return total;
}

function sustainedRunChecks(run, options) {
  const failures = [];
  const check = (name, ok, detail = "") => {
    if (!ok) failures.push(`${name}${detail ? ` (${detail})` : ""}`);
  };
  const details = run.details ?? {};
  const fixture = details.fixture ?? {};
  check("fixture.songs", fixture.songs === 5, `got ${fixture.songs}`);
  check(
    "fixture.requested_songs_option",
    fixture.requested_songs_option === options.songs,
    `expected ${options.songs}, got ${fixture.requested_songs_option}`,
  );
  check(
    "fixture.audio_bytes_each",
    fixture.audio_bytes_each === options.audioBytes,
    `expected ${options.audioBytes}, got ${fixture.audio_bytes_each}`,
  );
  check("fixture.plays_per_side", fixture.plays_per_side === 1000, `got ${fixture.plays_per_side}`);
  check(
    "fixture.plays_per_group",
    fixture.plays_per_group === 2000,
    `got ${fixture.plays_per_group}`,
  );
  check(
    "fixture.relation_to_songs",
    typeof fixture.relation_to_songs === "string" &&
      fixture.relation_to_songs.includes("fixed five-song"),
  );
  check("aggregate.subcases", details.aggregate?.subcase_count === 11);
  check(
    "aggregate.requests_parity",
    details.aggregate?.client_requests === details.aggregate?.server_requests &&
      run.client_stats.total_requests === run.server_stats.total_requests,
  );

  const combos = comboMap(run);
  check("layouts.combo_count", combos.size === 6, `got ${combos.size}`);
  for (const layout of ["same_song", "same_page", "cross_shard"]) {
    for (const mode of ["per_play", "batch"]) {
      const name = `layouts.${layout}.${mode}`;
      const combo = combos.get(`${layout}:${mode}`);
      if (!combo) {
        check(`${name}.present`, false);
        continue;
      }
      check(`${name}.plays`, combo.group_total_plays === 2000 && combo.plays_per_side === 1000);
      check(`${name}.stats_consistent`, combo.stats_consistent === true);
      check(`${name}.catalog_consistent`, combo.catalog_consistent === true);
      check(`${name}.zero_audio_transfer`, combo.zero_audio_transfer === true);
      check(
        `${name}.content_zero`,
        combo.content_requests === 0 &&
          combo.content_upload_bytes === 0 &&
          combo.content_open_bytes === 0,
      );
      check(
        `${name}.event_driven`,
        combo.scheduled_timers === 0 &&
          combo.deadline_events === 0 &&
          combo.sync_events === 2,
      );
      check(
        `${name}.final_clean`,
        combo.final_pending === false &&
          combo.final_frozen === false &&
          combo.final_remaining === 0,
      );
      check(`${name}.retry`, combo.retries >= 1 && combo.root_writes_changed >= 1);
      check(
        `${name}.receipts`,
        Object.keys(combo.receipts_after ?? {}).length === 2 &&
          combo.head_bytes_before > 0 &&
          combo.head_bytes_after > 0,
      );
      const expectedRecords = layout === "same_song" ? 1 : 2;
      check(`${name}.stats_records`, combo.stats_records === expectedRecords);
      check(
        `${name}.stats_pages`,
        combo.stats_pages === (layout === "cross_shard" ? 2 : 1),
      );
      check(
        `${name}.same_page_conflict`,
        combo.same_page_conflict === (layout !== "cross_shard"),
      );
      if (layout === "same_page") {
        check(
          `${name}.same_page_explanation`,
          combo.same_page_retry_own_slot_reads >= 1 &&
            typeof combo.same_page_explanation === "string" &&
            combo.same_page_explanation.includes("slot"),
        );
      }
      if (mode === "per_play") {
        check(`${name}.root_writes_ok`, combo.root_writes_ok === 2000, `got ${combo.root_writes_ok}`);
      } else {
        check(`${name}.root_writes_ok`, combo.root_writes_ok === 64, `got ${combo.root_writes_ok}`);
      }
      check(
        `${name}.per_writer_counts`,
        sumWriterCounts(combo, combo.writer_a) === 1000 &&
          sumWriterCounts(combo, combo.writer_b) === 1000 &&
          Object.values(combo.song_totals ?? {}).reduce((sum, value) => sum + value, 0) === 2000,
      );
      check(
        `${name}.measured_parity`,
        combo.client_stats.total_requests === combo.server_stats.total_requests &&
          combo.client_stats.total_requests > 0,
      );
    }
    const perPlay = combos.get(`${layout}:per_play`);
    const batch = combos.get(`${layout}:batch`);
    if (perPlay && batch) {
      const name = `layouts.${layout}.batch_reduces`;
      check(`${name}.root_writes_ok`, batch.root_writes_ok < perPlay.root_writes_ok);
      check(`${name}.root_writes`, batch.root_writes < perPlay.root_writes);
      check(`${name}.root_write_bytes`, batch.root_write_bytes < perPlay.root_write_bytes);
      check(`${name}.page_put_bytes`, batch.page_put_bytes < perPlay.page_put_bytes);
      check(`${name}.page_puts`, batch.page_puts < perPlay.page_puts);
      check(`${name}.total_requests`, batch.total_requests < perPlay.total_requests);
      const perPlayBatchId = Object.values(perPlay.receipts_after ?? {}).reduce(
        (sum, value) => sum + value,
        0,
      );
      const batchBatchId = Object.values(batch.receipts_after ?? {}).reduce(
        (sum, value) => sum + value,
        0,
      );
      check(`${name}.receipt_batch_ids`, batchBatchId < perPlayBatchId);
    }
  }
  const split = details.layouts?.per_device_split ?? {};
  check(
    "layouts.per_device_split",
    split.worth_further_evaluation === false &&
      split.v1_model_changed === false &&
      split.evidence?.same_page_conflict_observed === true &&
      typeof split.conclusion === "string" &&
      split.conclusion.includes("not worth further evaluation"),
  );

  const disconnect = details.disconnect ?? {};
  check("disconnect.total_plays", disconnect.total_plays === 2000);
  check("disconnect.stats_consistent", disconnect.stats_consistent === true);
  check("disconnect.zero_audio_transfer", disconnect.zero_audio_transfer === true);
  check(
    "disconnect.recovery",
    disconnect.disconnects >= 4 &&
      disconnect.reconnects >= 4 &&
      disconnect.offline_plays >= 1 &&
      disconnect.deferred_flushes >= 1 &&
      disconnect.lost_response_recoveries === 2,
  );
  check(
    "disconnect.clean",
    disconnect.scheduled_timers === 0 &&
      disconnect.deadline_events === 0 &&
      disconnect.sync_events === 2 &&
      disconnect.root_writes_changed === 0 &&
      disconnect.root_writes_ok >= 2 &&
      disconnect.final_pending === false &&
      disconnect.final_frozen === false &&
      disconnect.final_remaining === 0 &&
      Object.keys(disconnect.receipts_after ?? {}).length === 2,
  );
  check(
    "disconnect.local_counts",
    disconnect.local_counts?.a === 1000 && disconnect.local_counts?.b === 1000,
  );
  check(
    "disconnect.catalog",
    disconnect.object_counts?.total > 0 && disconnect.stats_consistent === true,
  );

  const rejoin = details.rejoin ?? {};
  check(
    "rejoin.plays",
    rejoin.plays?.total === 155 &&
      rejoin.plays?.a === 100 &&
      rejoin.plays?.b_deleted === 50 &&
      rejoin.plays?.b2_rejoined === 5,
  );
  check(
    "rejoin.consistency",
    rejoin.stats_consistent === true &&
      rejoin.catalog_consistent === true &&
      rejoin.final_content_verified === true &&
      rejoin.final_pending === false &&
      rejoin.final_frozen === false &&
      rejoin.final_remaining === 0,
  );
  check(
    "rejoin.claim_and_orphan",
    rejoin.claim?.complete === true &&
      rejoin.claim?.blob_readable === true &&
      rejoin.claim?.in_cleanup_candidates === true &&
      rejoin.claim?.blob_in_cleanup_candidates === true &&
      rejoin.cleanup_preview?.complete === true &&
      rejoin.cleanup_preview?.claims_complete === 1 &&
      rejoin.cleanup_preview?.old_originals_objects === 1 &&
      rejoin.cleanup_preview?.old_originals_bytes === rejoin.claim?.byte_len &&
      rejoin.cleanup_preview?.unknown_bytes === 0,
  );
  check(
    "rejoin.mappings",
    rejoin.rejoined_device?.mappings?.expected === 5 &&
      rejoin.rejoined_device?.mappings?.matched_local === 5 &&
      rejoin.rejoined_device?.mappings?.matched_shared === 5 &&
      rejoin.rejoined_device?.mappings?.confirmed === 5 &&
      rejoin.rejoined_device?.mappings?.audio_match === 5 &&
      rejoin.rejoined_device?.mappings?.mismatches?.length === 0,
  );
  check(
    "rejoin.receipts_and_local",
    Object.keys(rejoin.receipts_after ?? {}).length === 3 &&
      rejoin.local_counts?.a === 100 &&
      rejoin.local_counts?.b2 === 5 &&
      rejoin.deleted_device?.local_count === 50 &&
      rejoin.rejoined_device?.local_count === 5,
  );

  const maintenance = details.maintenance ?? {};
  const normal = maintenance.normal ?? {};
  const normalBefore = normal.preview_before ?? {};
  const normalAfter = normal.preview_after ?? {};
  check(
    "maintenance.normal.inventory",
    normalBefore.complete === true &&
      normalBefore.effective?.objects > 0 &&
      normalBefore.protected?.objects >= 4 &&
      normalBefore.reclaimable?.objects >= 6 &&
      normalBefore.unknown?.objects === 1 &&
      normalBefore.claims?.held === 2 &&
      normalBefore.claims?.complete === 1 &&
      normalBefore.claims?.abandoned === 1 &&
      normalBefore.multipart?.uploads === 1 &&
      normalBefore.multipart?.bytes === null &&
      normalBefore.historical_versions?.state === "Disabled" &&
      normalBefore.physical?.total_physical_bytes === null &&
      normalBefore.physical?.incomplete_multipart_bytes === null,
  );
  check(
    "maintenance.normal.after",
    normalAfter.complete === true &&
      normalAfter.candidates?.length === 0 &&
      normalAfter.claims?.held === 1 &&
      normalAfter.claims?.complete === 0 &&
      normalAfter.claims?.abandoned === 0 &&
      normalAfter.unknown?.bytes === normalBefore.unknown?.bytes &&
      normalAfter.multipart?.uploads === 1 &&
      normalAfter.physical?.total_physical_bytes === null &&
      normalAfter.orphan_costs?.historical_pages?.objects === 0,
  );
  check(
    "maintenance.normal.report",
    normal.report?.stop === "Completed" &&
      normal.report?.released === true &&
      normal.report?.recovery_required === false &&
      normal.report?.issued?.length >= 6 &&
      normal.report.issued.every((item) => item.result === "Deleted") &&
      normal.report?.pending === 0 &&
      normal.report?.remaining === 0 &&
      normal.report?.exit?.resource_space_id !== normal.head_before?.resource_space_id &&
      normal.report?.exit?.version === normal.head_before?.version + 2 &&
      normal.head_after?.mode === "Normal",
  );
  check(
    "maintenance.normal.checkpoint",
    normal.checkpoint?.present_after_cleanup === true &&
      normal.checkpoint?.restored_offset === normal.checkpoint?.bytes &&
      normal.checkpoint?.restored_digest_matches === true &&
      normal.checkpoint?.bytes > 0,
  );
  check(
    "maintenance.normal.catalog",
    normal.catalog_readable === 5 && normal.catalog?.songs === 5 && normal.catalog?.audio_resources === 5,
  );

  const deny = maintenance.deny_claim_delete ?? {};
  const denyBefore = deny.preview_before ?? {};
  const denyAfter = deny.preview_after ?? {};
  check(
    "maintenance.deny.claim",
    deny.reclaim_outcome?.includes("Retained(Permission)") &&
      deny.claim?.complete_after === true &&
      deny.claim?.claim_key_retained === true &&
      deny.claim?.blob_readable === true &&
      deny.claim?.blob_key_retained === true &&
      deny.preview_before?.complete === true &&
      denyBefore.claims?.complete === 1,
  );
  check(
    "maintenance.deny.cleanup_stop",
    deny.report?.stop === "Denied" &&
      deny.report?.recovery_required === true &&
      deny.report?.released === false &&
      deny.report?.issued?.length === 1 &&
      deny.report?.issued?.[0]?.result === "Denied" &&
      deny.report?.pending === 0 &&
      deny.report?.remaining === 0 &&
      deny.report?.exit === false &&
      deny.maintenance_root === true,
  );
  check(
    "maintenance.deny.recovery",
    deny.recovery?.resource_space_id !== deny.head_before?.resource_space_id &&
      deny.recovery?.publish_id !== deny.head_before?.publish_id &&
      deny.recovery?.version === deny.head_before?.version + 2 &&
      deny.head_after?.mode === "Normal" &&
      deny.preview_after?.complete === true &&
      denyAfter.claims?.complete === 1 &&
      denyAfter.candidates?.some((item) => item.key === deny.claim?.key) &&
      denyAfter.candidates?.some((item) => item.key === deny.claim?.blob_key) &&
      deny.catalog_readable === 5,
  );

  const versioning = maintenance.versioning ?? {};
  const versionBefore = versioning.preview_before ?? {};
  const versionAfter = versioning.preview_after ?? {};
  check(
    "maintenance.versioning.inventory",
    versionBefore.complete === true &&
      versionBefore.physical?.versioning === "Enabled" &&
      versionBefore.historical_versions?.state === "Enabled" &&
      versionBefore.historical_versions?.entries !== null &&
      versionBefore.historical_versions?.history?.objects === 2 &&
      versionBefore.historical_versions?.history?.bytes === 300 &&
      versionBefore.physical?.historical_version_bytes === 300 &&
      versionBefore.physical?.total_physical_bytes === null &&
      versionBefore.physical?.incomplete_multipart_bytes === 0,
  );
  check(
    "maintenance.versioning.cleanup",
    versioning.report?.stop === "Completed" &&
      versioning.report?.released === true &&
      versioning.report?.issued?.length === 1 &&
      versioning.report?.issued?.[0]?.result === "Deleted" &&
      versioning.report?.exit?.resource_space_id !== versioning.head_before?.resource_space_id &&
      versioning.head_after?.mode === "Normal",
  );
  check(
    "maintenance.versioning.history_retained",
    versionAfter.complete === true &&
      versionAfter.physical?.versioning === "Enabled" &&
      versionAfter.historical_versions?.history?.objects === 2 &&
      versionAfter.historical_versions?.history?.bytes === 300 &&
      versionAfter.physical?.historical_version_bytes === 300 &&
      versionAfter.physical?.total_physical_bytes === null &&
      versioning.history_after?.state === "Enabled" &&
      versioning.history_after?.history_objects === 2 &&
      versioning.history_after?.history_bytes === 300 &&
      versioning.history_after?.v1_present === true &&
      versioning.history_after?.delete_marker_present === true &&
      versioning.catalog_readable === 5,
  );

  return failures;
}

export function sustainedSpecificChecks(scenarios, assertions, options) {
  const add = (name, ok, detail) => assertions.push({ name, ok: Boolean(ok), detail });
  const runs = runOf(scenarios, "sustained");
  if (runs.length === 0) return;
  const failures = runs.flatMap((run, index) =>
    sustainedRunChecks(run, options).map((failure) => `run ${index}: ${failure}`),
  );
  add(
    "sustained.layouts_modes_maintenance",
    failures.length === 0,
    failures.length === 0 ? `${runs.length} run(s) ok` : failures.slice(0, 12).join("; "),
  );
  add(
    "sustained.fixture_scale_declared",
    runs.every(
      (run) =>
        run.details?.fixture?.songs === 5 &&
        run.details?.fixture?.plays_per_group === 2000 &&
        run.details?.fixture?.requested_songs_option === options.songs,
    ),
    `fixed five-song fixture; --songs ${options.songs} recorded only`,
  );
  add(
    "sustained.counter_self_checks",
    runs.every((run) => run.counter_self_check?.ok === true),
    `${runs.length} positive counter self-check(s)`,
  );
}
