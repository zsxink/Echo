import { serverBackend, wakeupsUnavailable } from "./constants.mjs";

function claimRequests(stats) {
  return (
    stats.claim_reads +
    stats.claim_creates +
    stats.claim_replaces +
    stats.claim_deletes +
    stats.original_heads
  );
}

function contentRequests(stats) {
  return stats.content_opens + stats.content_creates;
}

function controlRequests(stats) {
  return stats.total_requests - contentRequests(stats);
}

function statsSummary(report) {
  const client = report.client_stats;
  const server = report.server_stats;
  const files = report.file_stats;
  return {
    wall_ms: report.wall_ms,
    client_cpu_s: report.client_rusage.cpu_s,
    client_user_s: report.client_rusage.user_s,
    client_sys_s: report.client_rusage.sys_s,
    server_cpu_s: report.server_window_rusage.cpu_s,
    server_user_s: report.server_window_rusage.user_s,
    server_sys_s: report.server_window_rusage.sys_s,
    client_max_rss_bytes: report.client_process_rusage.max_rss_bytes,
    server_max_rss_bytes: report.server_process_rusage.max_rss_bytes,
    client_ctx_switches:
      report.client_rusage.voluntary_ctx_switches +
      report.client_rusage.involuntary_ctx_switches,
    server_ctx_switches:
      report.server_window_rusage.voluntary_ctx_switches +
      report.server_window_rusage.involuntary_ctx_switches,
    client_block_io_ops: report.client_rusage.inblock_ops + report.client_rusage.outblock_ops,
    server_block_io_ops:
      report.server_window_rusage.inblock_ops + report.server_window_rusage.outblock_ops,
    client_total_requests: client.total_requests,
    server_total_requests: server.total_requests,
    client_control_requests: controlRequests(client),
    server_control_requests: controlRequests(server),
    client_content_requests: contentRequests(client),
    server_content_requests: contentRequests(server),
    client_claim_requests: claimRequests(client),
    server_claim_requests: claimRequests(server),
    client_page_put_hashed_bytes: client.page_put_hashed_bytes,
    client_page_get_hashed_bytes: client.page_get_hashed_bytes,
    client_content_create_hashed_bytes: client.content_create_hashed_bytes,
    client_content_open_hashed_bytes: client.content_open_hashed_bytes,
    client_download_verify_hashed_bytes: files.download_verify_hashed_bytes,
    client_download_restore_hashed_bytes: files.download_restore_hashed_bytes,
    server_root_write_hashed_bytes: server.root_write_hashed_bytes,
    server_page_put_hashed_bytes: server.page_put_hashed_bytes,
    server_content_create_hashed_bytes: server.content_create_hashed_bytes,
    server_claim_hashed_bytes: server.claim_hashed_bytes,
    client_content_upload_bytes: client.content_upload_bytes,
    server_content_upload_bytes: server.content_upload_bytes,
    client_content_open_bytes: client.content_open_bytes,
    server_content_open_bytes: server.content_open_bytes,
    client_page_put_bytes: client.page_put_bytes,
    server_page_put_bytes: server.page_put_bytes,
    client_page_get_bytes: client.page_get_bytes,
    server_page_get_bytes: server.page_get_bytes,
    client_root_write_bytes: client.root_write_bytes,
    server_root_write_bytes: server.root_write_bytes,
    client_claim_bytes_read: client.claim_bytes_read,
    server_claim_bytes_read: server.claim_bytes_read,
    client_claim_bytes_written: client.claim_bytes_written,
    server_claim_bytes_written: server.claim_bytes_written,
    client_original_read_bytes: files.original_read_bytes,
    client_original_opens: files.original_opens,
    client_download_stage_bytes: files.download_stage_bytes,
    client_download_stage_peak_bytes: files.download_stage_peak_bytes,
    client_download_publish_bytes: files.download_publish_bytes,
    server_disk_read_bytes: server.server_disk_read_bytes,
    server_disk_write_bytes: server.server_disk_write_bytes,
    server_staging_bytes: server.server_staging_bytes,
    server_staging_peak_bytes: server.server_staging_peak_bytes,
    client_upload_buffer_peak_bytes: client.upload_buffer_peak_bytes,
  };
}

export function aggregateScenario(runs) {
  const metrics = {};
  const summaries = runs.map(statsSummary);
  for (const key of Object.keys(summaries[0] ?? {})) {
    const values = summaries.map((summary) => summary[key]);
    const total = values.reduce((sum, value) => sum + value, 0);
    metrics[key] = {
      min: Math.min(...values),
      max: Math.max(...values),
      mean: total / values.length,
    };
  }
  return { run_count: runs.length, metrics };
}

export function methodology(options) {
  return {
    measurement_model:
      "one OS process per client and server role; the server is a loopback counting stand-in, not RustFS",
    server_backend: serverBackend,
    client_backend:
      "real echo-core object-store paths over TCP loopback with real temporary files and BLAKE3; large scenarios use the compact in-memory local control plane, idle uses the real desktop composition root (SQLite, local directory, real hasher), sustained uses the compact local control plane plus real local playback/commit and real maintenance/claims paths",
    units: {
      cpu: "seconds from getrusage(2) (user + sys), separately for client and server processes",
      wakeups: wakeupsUnavailable,
      context_switches: "voluntary + involuntary from getrusage(2), separate per process",
      peak_rss:
        "ru_maxrss from getrusage(2) per process; this is a process-lifetime high-water mark, not an isolated window peak",
      logical_io:
        "server_disk_read/write_bytes and file_stats original/download bytes are bytes processed by the benchmark adapters; inblock_ops/outblock_ops are OS block I/O operation counts from getrusage(2)",
      hashing:
        "per-stage BLAKE3 bytes are recorded separately for client page/content/download stages and server root/page/content/claim stages",
      staging:
        "server staging writes/bytes/peak and client upload buffer/download staging/verify/restore/publish are recorded separately",
      control_requests:
        "total_requests minus content requests; head/page/root/claim counters are recorded individually",
    },
    known_gaps: [
      "wakeups are not directly measurable on this platform with getrusage(2); context switches are reported instead and must not be read as wakeups",
      "max_rss_bytes is a process-lifetime high-water mark",
      "the server is a loopback counting stand-in, not RustFS: no TLS, auth, bucket versioning, or remote network cost",
      "large scenarios use the compact in-memory local control plane, so local SQLite/local-directory disk I/O is not byte-counted there",
      "idle uses the real desktop composition root and real SQLite/local files, but local control-plane and SQLite I/O are not separately byte-counted",
      "loopback TCP body bytes are counted by the protocol adapter, not by a NIC counter",
      "sustained uses a fixed five-song fixture and does not generate the default --songs count; its loopback server has limited versioning/multipart/claim-deny simulation and is not RustFS",
      "sustained download checkpoints are local staging files verified by restore offset/digest; remote cleanup never deletes local files",
      "real RustFS performance collection for sustained remains pending; current sustained evidence is on the loopback counting stand-in",
    ],
    reserved_options: {
      scenario_sustained: "implemented for task 6.3 (fixed five-song fixture)",
      scenario_long_lived: "task 6.6 runs in isolation with a local RustFS instance",
      commits: options.commits,
      page_kib: options.pageKib,
      note: "accepted and recorded for the long-lived workload; task 6.2/6.3 scenarios do not consume commits/page-kib",
    },
  };
}

export function printSummary(report) {
  console.log("\n=== object-store budget summary ===");
  for (const [name, entry] of Object.entries(report.scenarios)) {
    const metrics = entry.summary.metrics;
    const line = [
      `${name}: ${entry.runs.length} run(s)`,
      `wall=${metrics.wall_ms?.mean?.toFixed(0)}ms`,
      `client_cpu=${metrics.client_cpu_s?.mean?.toFixed(3)}s`,
      `server_cpu=${metrics.server_cpu_s?.mean?.toFixed(3)}s`,
      `client_rss=${metrics.client_max_rss_bytes?.max ?? 0}B`,
      `server_rss=${metrics.server_max_rss_bytes?.max ?? 0}B`,
      `client_req=${metrics.client_total_requests?.max ?? 0}`,
      `server_req=${metrics.server_total_requests?.max ?? 0}`,
      `upload=${metrics.server_content_upload_bytes?.max ?? 0}B`,
      `open=${metrics.server_content_open_bytes?.max ?? 0}B`,
      `claims=${metrics.server_claim_requests?.max ?? 0}`,
    ].join(" ");
    console.log(line);
  }
  if (report.negative_checks.length > 0) {
    console.log("\nnegative injections:");
    for (const check of report.negative_checks) {
      console.log(
        `  ${check.name}: ${check.passed ? "ok" : "FAILED"} (exit ${check.exit_code}, marker=${check.marker_found})`,
      );
    }
  }
  const failed = report.assertions.filter((item) => !item.ok);
  console.log(`\nassertions: ${report.assertions.length - failed.length}/${report.assertions.length} passed`);
  if (failed.length > 0) {
    for (const item of failed) {
      console.error(`FAIL ${item.name}: ${item.detail}`);
    }
  }
  console.log(`result: ${report.passed ? "PASS" : "FAIL"}`);
}
