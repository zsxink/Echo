import { serverBackend } from "./constants.mjs";
import { sustainedSpecificChecks } from "./sustained.mjs";

function postManualSyncQuiet(run, expectedRequests, expectedHeadGets) {
  const post = run.details.post;
  const client = post.client_stats;
  const server = post.server_stats;
  const files = post.file_stats;
  const claims = (stats) =>
    stats.claim_reads +
    stats.claim_creates +
    stats.claim_replaces +
    stats.claim_deletes +
    stats.original_heads;
  const clientHashed =
    client.page_put_hashed_bytes +
    client.page_get_hashed_bytes +
    client.content_create_hashed_bytes +
    client.content_open_hashed_bytes;
  const serverHashed =
    server.root_write_hashed_bytes +
    server.page_put_hashed_bytes +
    server.page_get_hashed_bytes +
    server.content_create_hashed_bytes +
    server.content_open_hashed_bytes +
    server.claim_hashed_bytes;
  return (
    post.connects === expectedRequests &&
    post.hasher_calls === 0 &&
    client.total_requests === expectedRequests &&
    server.total_requests === expectedRequests &&
    client.head_gets === expectedHeadGets &&
    server.head_gets === expectedHeadGets &&
    client.page_gets === 0 &&
    server.page_gets === 0 &&
    claims(client) === 0 &&
    claims(server) === 0 &&
    client.root_writes === 0 &&
    server.root_writes === 0 &&
    client.root_write_bytes === 0 &&
    server.root_write_bytes === 0 &&
    client.content_opens === 0 &&
    server.content_opens === 0 &&
    client.content_creates === 0 &&
    server.content_creates === 0 &&
    client.content_upload_bytes === 0 &&
    server.content_upload_bytes === 0 &&
    client.content_open_bytes === 0 &&
    server.content_open_bytes === 0 &&
    clientHashed === 0 &&
    serverHashed === 0 &&
    files.original_opens === 0 &&
    files.original_read_bytes === 0 &&
    files.download_stage_bytes === 0 &&
    files.download_publish_count === 0 &&
    files.download_verify_hashed_bytes === 0 &&
    files.download_restore_hashed_bytes === 0
  );
}

function scenarioSpecificChecks(scenarios, assertions) {
  const add = (name, ok, detail) => assertions.push({ name, ok: Boolean(ok), detail });
  const runsOf = (name) => scenarios[name]?.runs ?? [];
  const everyRun = (name, predicate) => runsOf(name).every(predicate);
  const describe = (name, predicate) => {
    const runs = runsOf(name);
    if (runs.length === 0) return `${name}: no runs`;
    const failed = runs.find((run) => !predicate(run));
    return failed ? `${name} run ${failed.run_index} failed` : `${name}: ${runs.length} run(s) ok`;
  };

  if (runsOf("initial").length > 0) {
    const initial = runsOf("initial");
    add(
      "initial.zero_claims",
      initial.every(
        (run) =>
          run.server_stats.claim_reads === 0 &&
          run.server_stats.claim_creates === 0 &&
          run.server_stats.claim_replaces === 0 &&
          run.server_stats.claim_deletes === 0 &&
          run.server_stats.original_heads === 0 &&
          run.client_stats.claim_reads === 0 &&
          run.client_stats.claim_creates === 0 &&
          run.client_stats.claim_replaces === 0 &&
          run.client_stats.claim_deletes === 0 &&
          run.client_stats.original_heads === 0,
      ),
      describe("initial", () => true),
    );
    add(
      "initial.one_content_per_song",
      initial.every(
        (run) =>
          run.server_stats.content_creates === run.songs &&
          run.client_stats.content_creates === run.songs &&
          run.server_stats.content_upload_bytes ===
            run.songs * run.audio_bytes_each &&
          run.client_stats.content_upload_bytes ===
            run.songs * run.audio_bytes_each &&
          run.server_stats.content_create_hashed_bytes ===
            run.songs * run.audio_bytes_each &&
          run.client_stats.content_create_hashed_bytes ===
            run.songs * run.audio_bytes_each,
      ),
      describe("initial", () => true),
    );
    add(
      "initial.no_per_song_head_or_download",
      initial.every(
        (run) =>
          run.server_stats.original_heads === 0 &&
          run.server_stats.content_opens === run.songs &&
          run.server_stats.content_open_bytes === 0 &&
          run.file_stats.download_stage_bytes === 0 &&
          run.file_stats.download_publish_count === 0 &&
          run.file_stats.download_verify_hashed_bytes === 0 &&
          run.file_stats.download_restore_hashed_bytes === 0,
      ),
      describe("initial", () => true),
    );
    add(
      "initial.server_staging_and_disk_io",
      initial.every(
        (run) =>
          run.server_stats.server_staging_writes ===
            run.server_stats.content_creates + run.server_stats.page_puts &&
          run.server_stats.server_staging_bytes ===
            run.server_stats.server_disk_write_bytes &&
          run.server_stats.server_staging_peak_bytes > 0 &&
          run.server_stats.server_disk_write_bytes ===
            run.server_stats.content_upload_bytes + run.server_stats.page_put_bytes &&
          run.server_stats.server_disk_read_bytes === run.server_stats.page_get_bytes,
      ),
      describe("initial", () => true),
    );
  }

  for (const name of ["overlap_forward", "overlap_reverse"]) {
    if (runsOf(name).length === 0) continue;
    add(
      `${name}.zero_audio_transfer_and_rehash`,
      everyRun(
        name,
        (run) =>
          run.server_stats.content_opens === 0 &&
          run.server_stats.content_creates === 0 &&
          run.server_stats.content_open_bytes === 0 &&
          run.server_stats.content_upload_bytes === 0 &&
          run.server_stats.content_open_hashed_bytes === 0 &&
          run.server_stats.content_create_hashed_bytes === 0 &&
          run.server_stats.original_heads === 0 &&
          run.client_stats.content_opens === 0 &&
          run.client_stats.content_creates === 0 &&
          run.client_stats.content_open_bytes === 0 &&
          run.client_stats.content_upload_bytes === 0 &&
          run.client_stats.content_open_hashed_bytes === 0 &&
          run.client_stats.content_create_hashed_bytes === 0 &&
          run.client_stats.original_heads === 0 &&
          run.file_stats.original_opens === 0 &&
          run.file_stats.original_read_bytes === 0 &&
          run.file_stats.download_stage_bytes === 0 &&
          run.file_stats.download_publish_count === 0 &&
          run.file_stats.download_verify_hashed_bytes === 0 &&
          run.file_stats.download_restore_hashed_bytes === 0,
      ),
      describe(name, () => true),
    );
    add(
      `${name}.zero_claims_and_metadata_only`,
      everyRun(
        name,
        (run) =>
          run.server_stats.claim_reads === 0 &&
          run.server_stats.claim_creates === 0 &&
          run.server_stats.claim_replaces === 0 &&
          run.server_stats.claim_deletes === 0 &&
          run.client_stats.claim_reads === 0 &&
          run.client_stats.claim_creates === 0 &&
          run.client_stats.claim_replaces === 0 &&
          run.client_stats.claim_deletes === 0 &&
          run.details.preview.upload.bytes === 0 &&
          run.details.preview.download.bytes === 0 &&
          run.details.outcome.uploaded.bytes === 0 &&
          run.details.outcome.downloaded.bytes === 0 &&
          run.details.outcome.complete === true &&
          run.details.mappings.matched_local === run.songs &&
          run.details.mappings.matched_shared === run.songs &&
          run.details.mappings.confirmed === run.songs &&
          run.details.mappings.audio_match === run.songs &&
          run.details.mappings.mismatches.length === 0,
      ),
      describe(name, () => true),
    );
  }

  if (runsOf("contention").length > 0) {
    add(
      "contention.single_body_and_resource",
      everyRun(
        "contention",
        (run) =>
          run.server_stats.content_creates === 1 &&
          run.client_stats.content_creates === 1 &&
          run.server_stats.content_upload_bytes === run.audio_bytes_each &&
          run.client_stats.content_upload_bytes === run.audio_bytes_each &&
          run.server_stats.content_opens === 0 &&
          run.server_stats.content_create_changed === 0 &&
          run.server_stats.claim_creates >= 1 &&
          run.server_stats.claim_creates <= 2 &&
          run.server_stats.claim_replaces >= 1 &&
          run.server_stats.claim_deletes <= 1 &&
          run.catalog.songs === 1 &&
          run.catalog.audio_resources === 1 &&
          run.catalog.resources_single_song === 1 &&
          (run.details.winner === "a" || run.details.winner === "b"),
      ),
      describe("contention", () => true),
    );
    add(
      "contention.mappings_and_attempts",
      everyRun(
        "contention",
        (run) =>
          run.details.mappings.a.matched_local === 1 &&
          run.details.mappings.a.matched_shared === 1 &&
          run.details.mappings.a.confirmed === 1 &&
          run.details.mappings.b.matched_local === 1 &&
          run.details.mappings.b.matched_shared === 1 &&
          run.details.mappings.b.confirmed === 1 &&
          run.details.attempts.a >= 1 &&
          run.details.attempts.b >= 1,
      ),
      describe("contention", () => true),
    );
  }

  if (runsOf("takeover").length > 0) {
    add(
      "takeover.conditional_replacement",
      everyRun(
        "takeover",
        (run) =>
          run.server_stats.claim_creates === 1 &&
          run.server_stats.claim_replaces >= 2 &&
          run.server_stats.claim_reads >= 2 &&
          run.server_stats.claim_deletes <= 1 &&
          run.server_stats.content_creates === 1 &&
          run.server_stats.content_upload_bytes === run.audio_bytes_each &&
          run.server_stats.content_create_changed === 0 &&
          run.server_stats.root_writes_ok === 1 &&
          run.server_stats.root_writes_changed === 0 &&
          run.file_stats.original_opens === 1 &&
          run.file_stats.original_read_bytes === run.audio_bytes_each &&
          run.details.takeover_wait_ms >= 1100 &&
          run.details.first_waiting.waiting === true &&
          run.details.first_waiting.failed === false,
      ),
      describe("takeover", () => true),
    );
    add(
      "takeover.single_resource_and_mapping",
      everyRun(
        "takeover",
        (run) =>
          run.catalog.songs === 1 &&
          run.catalog.audio_resources === 1 &&
          run.catalog.resources_single_song === 1 &&
          run.details.mappings.a.matched_local === 1 &&
          run.details.mappings.a.matched_shared === 1 &&
          run.details.mappings.a.confirmed === 1 &&
          run.details.mappings.b.matched_local === 1 &&
          run.details.mappings.b.matched_shared === 1 &&
          run.details.mappings.b.confirmed === 1,
      ),
      describe("takeover", () => true),
    );
  }

  for (const name of ["idle_enabled", "idle_disabled"]) {
    if (runsOf(name).length === 0) continue;
    add(
      `${name}.real_idle_window`,
      everyRun(
        name,
        (run) =>
          run.details.idle_seconds >= 0 &&
          run.details.idle_slept_seconds >= run.details.idle_seconds - 0.001 &&
          run.details.idle_wall_ms >= run.details.idle_seconds * 1000 &&
          run.client_stats.total_requests === 0 &&
          run.server_stats.total_requests === 0 &&
          run.details.idle_connects === 0 &&
          run.details.idle_hasher_calls === 0 &&
          run.details.idle_observer_callbacks === 0 &&
          run.details.idle_client_context_switches <= 8 &&
          run.details.idle_server_context_switches <= 8 &&
          run.client_rusage.cpu_s <= 0.1 &&
          run.server_window_rusage.cpu_s <= 0.1 &&
          run.file_stats.original_opens === 0 &&
          run.file_stats.original_read_bytes === 0 &&
          run.file_stats.download_stage_bytes === 0 &&
          run.file_stats.download_publish_count === 0,
      ),
      describe(name, () => true),
    );
    if (name === "idle_enabled") {
      add(
        "idle_enabled.post_manual_sync_runs",
        everyRun(
          name,
          (run) =>
            postManualSyncQuiet(run, 1, 1) &&
            (run.details.post.event.startsWith("Started") ||
              run.details.post.event.startsWith("Coalesced")) &&
            run.details.post.wait.includes("Synced") &&
            run.details.post.status.includes("Idle"),
        ),
        describe(name, () => true),
      );
    } else {
      add(
        "idle_disabled.post_manual_sync_noop",
        everyRun(
          name,
          (run) =>
            postManualSyncQuiet(run, 0, 0) &&
            run.details.post.status.includes("Disabled"),
        ),
        describe(name, () => true),
      );
    }
  }
}

export function evaluateAssertions(scenarios, negativeChecks, options) {
  const assertions = [];
  const add = (name, ok, detail) => assertions.push({ name, ok: Boolean(ok), detail });

  const allReports = Object.values(scenarios).flatMap((entry) => entry.runs);
  add(
    "reports.present",
    allReports.length > 0,
    `${allReports.length} report(s) across ${Object.keys(scenarios).length} scenario(s)`,
  );
  add(
    "reports.all_checks_ok",
    allReports.every((report) => report.checks.every((check) => check.ok)),
    `${allReports.reduce((sum, report) => sum + report.checks.length, 0)} Rust checks`,
  );
  add(
    "reports.counter_self_checks_ok",
    allReports.every((report) => report.counter_self_check?.ok === true),
    `${allReports.length} counter self-check(s)`,
  );
  add(
    "reports.request_parity",
    allReports.every(
      (report) => report.client_stats.total_requests === report.server_stats.total_requests,
    ),
    "client total_requests equals server total_requests for every report",
  );
  add(
    "reports.server_backend_declared",
    allReports.every((report) => report.server_backend === serverBackend),
    serverBackend,
  );
  add(
    "reports.runs_count",
    ["initial", "overlap_forward", "overlap_reverse", "contention", "takeover"].every(
      (name) =>
        !options.scenarioSelection.has(name === "overlap_forward" || name === "overlap_reverse" ? "overlap" : name) ||
        (scenarios[name]?.runs.length ?? 0) === options.runs,
    ) && (!options.scenarioSelection.has("idle") ||
      ["idle_enabled", "idle_disabled"].every(
        (name) => (scenarios[name]?.runs.length ?? 0) === options.runs,
      )) && (!options.scenarioSelection.has("sustained") ||
      (scenarios.sustained?.runs.length ?? 0) === options.runs),
    `runs=${options.runs}`,
  );
  add(
    "idle.requested_window",
    !options.scenarioSelection.has("idle") ||
      ["idle_enabled", "idle_disabled"].every((name) =>
        (scenarios[name]?.runs ?? []).every(
          (run) => run.details.idle_seconds === options.idleSeconds,
        ),
      ),
    `idle_seconds=${options.idleSeconds}`,
  );

  scenarioSpecificChecks(scenarios, assertions);
  sustainedSpecificChecks(scenarios, assertions, options);

  if (options.negativeChecks) {
    add(
      "negative.over_budget_fails",
      negativeChecks.some(
        (check) => check.name === "over-budget" && check.passed && check.exit_code !== 0,
      ),
      negativeChecks.find((check) => check.name === "over-budget")?.error_excerpt ?? "missing",
    );
    add(
      "negative.counter_failure_fails",
      negativeChecks.some(
        (check) => check.name === "counter-failure" && check.passed && check.exit_code !== 0,
      ),
      negativeChecks.find((check) => check.name === "counter-failure")?.error_excerpt ?? "missing",
    );
  }
  return assertions;
}
