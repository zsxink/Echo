#!/usr/bin/env node
// Read-only comparison helper: Windows markers vs the macOS baseline values
// transcribed from docs/verification/lan-sync-performance-baseline-2026-12-05.md.
//
// Usage:
//   node scripts/verify/windows-baseline/compare.mjs
//   node scripts/verify/windows-baseline/compare.mjs --evidence <dir>
//
// The default evidence directory is the committed dataset under
// docs/verification/evidence/lan-sync-baseline-2026-12-05-windows.
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = join(here, "..", "..", "..");
const args = process.argv.slice(2);
const option = (name, fallback) => {
  const i = args.indexOf(`--${name}`);
  return i >= 0 && args[i + 1] ? args[i + 1] : fallback;
};
const evidence = option(
  "evidence",
  join(repoRoot, "docs/verification/evidence/lan-sync-baseline-2026-12-05-windows"),
);

const marker = (sub, id) =>
  JSON.parse(readFileSync(join(evidence, sub, `${id}.json`), "utf8")).markers[0];
const directMarker = (sub, id) =>
  JSON.parse(readFileSync(join(evidence, sub, `${id}.json`), "utf8")).markers[0];

const ratio = (a, b) => (b === 0 ? "—" : (a / b).toFixed(2) + "×");

function row(name, w, m) {
  console.log(`| ${name} | ${w} | ${m} | ${ratio(w, m)} |`);
}

const s1 = marker("release-clean", "S1");
const s1h = marker("release-clean", "S1-host");
const s2 = marker("release-clean", "S2");
const s4 = marker("release-clean", "S4");
const s5 = marker("release-clean", "S5");
const s6 = marker("release-clean", "S6");
const s7 = marker("release-clean", "S7");
const s8 = marker("release", "S8");
const s3k = marker("release", "S3-known");
const s3w = marker("release", "S3-warm");

console.log("## S8 p50 (ms)\n| op | windows | macos | ratio |\n| --- | ---: | ---: | ---: |");
const macosS8 = {
  symlink_metadata: 0.001,
  canonicalize: 0.009083,
  metadata: 0.000958,
  file_open: 0.008375,
  resolve_relative_3_level: 0.036209,
  resolve_relative_5_level: 0.0595,
};
for (const r of s8.rows) row(r.op, r.p50_ms.toFixed(6), macosS8[r.op]);

console.log("\n## S1 idle 60s\n| field | windows | macos | ratio |\n| --- | ---: | ---: | ---: |");
row("sync_off cpu_ms", s1.sync_off.cpu_ms, 0);
row("sync_on cpu_ms", s1.sync_on.cpu_ms, 70);
row("sync_on cpu_percent", s1.sync_on.cpu_percent_single_core.toFixed(4), 0.117);
row("watch_cycles", s1.sync_on.watch_cycles, 3);
row("host_commit_ledger_reads", s1.sync_on.host_commit_ledger_reads, 123);
row("sync_off rss_delta_bytes", s1.sync_off.rss_delta_bytes, 114688);
row("sync_on rss_delta_bytes", s1.sync_on.rss_delta_bytes, 180224);

console.log("\n## S1-host\n| field | windows | macos | ratio |\n| --- | ---: | ---: | ---: |");
row("cycles", s1h.cycles, 6);
row("cycle p50_ms", s1h.cycle.p50_ms.toFixed(3), 6.685);
row("cycle p95_ms", s1h.cycle.p95_ms.toFixed(3), 8.259);
row("cpu_ms", s1h.cpu_ms, 40);
row("cpu_percent", s1h.cpu_percent_single_core.toFixed(4), 0.067);
row("rss_delta_bytes", s1h.rss_delta_bytes, 278528);

console.log("\n## S2\n| field | windows | macos | ratio |\n| --- | ---: | ---: | ---: |");
row("cycle p50_ms", s2.cycle.p50_ms.toFixed(3), 1.749);
row("cycle p95_ms", s2.cycle.p95_ms.toFixed(3), 2.853);
row("cycle max_ms", s2.cycle.max_ms.toFixed(3), 3.183);
row("cycle mean_ms", s2.cycle.mean_ms.toFixed(3), 1.855);
row("setup p50_ms", s2.cycle_setup.p50_ms.toFixed(4), 0.012);
row("cpu_per_cycle_ms", s2.cycle_cpu_ms_per_cycle.toFixed(3), 3.5);
row("durable tx total", s2.durable_transactions_written.reduce((a, b) => a + b, 0), 0);
row("journal bytes total", s2.durable_journal_bytes_written.reduce((a, b) => a + b, 0), 0);
row("ledger reads total", s2.host_commit_ledger_reads.reduce((a, b) => a + b, 0), 20);
row("rss_delta_bytes", s2.rss_delta_bytes, 180224);

console.log("\n## S4\n| field | windows | macos | ratio |\n| --- | ---: | ---: | ---: |");
for (const b of s4.apply_batches) {
  const i = [1, 8, 64].indexOf(b.batch);
  row(`apply ${b.batch} wall_ms`, b.wall_ms.toFixed(2), [26.54, 37.34, 58.39][i]);
}
for (const b of s4.apply_batches) {
  const i = [1, 8, 64].indexOf(b.batch);
  row(`deferred ${b.batch} ms`, b.deferred_catch_up_ms.toFixed(2), [117.82, 586.06, 3136.33][i]);
}
for (const b of s4.apply_batches) {
  const i = [1, 8, 64].indexOf(b.batch);
  row(`apply bytes ${b.batch}`, b.apply_journal_bytes_written, [10140, 67592, 527936][i]);
  row(`deferred bytes ${b.batch}`, b.deferred_journal_bytes_written, [8543, 67107, 529407][i]);
  row(`durable tx ${b.batch}`, b.durable_transactions_written, 1);
}
row("watch latency p50_ms", s4.watch_latency.p50_ms.toFixed(2), 384.54);
row("watch latency p95_ms", s4.watch_latency.p95_ms.toFixed(2), 487.09);
row("watch apply p50_ms", s4.watch_apply.p50_ms.toFixed(2), 77.96);
row("watch apply p95_ms", s4.watch_apply.p95_ms.toFixed(2), 103.75);
row("follow-up p50_ms", s4.watch_apply_follow_up.p50_ms.toFixed(2), 183.79);
row("follow-up p95_ms", s4.watch_apply_follow_up.p95_ms.toFixed(2), 209.03);
row("subsequent publish ms", s4.subsequent_local_publish.wall_ms.toFixed(2), 396.05);

console.log("\n## S5\n| field | windows | macos | ratio |\n| --- | ---: | ---: | ---: |");
for (const t of s5.transfers) {
  const isMedium = t.label === "medium";
  row(`${isMedium ? "50MB" : "512MB"} upload MB/s`, t.upload_mb_per_second.toFixed(1), isMedium ? 171.1 : 183.7);
  row(`${isMedium ? "50MB" : "512MB"} download MB/s`, t.download_mb_per_second.toFixed(1), isMedium ? 149.7 : 155.5);
  row(`${isMedium ? "50MB" : "512MB"} upload requests`, t.upload_requests, isMedium ? 15 : 130);
  row(`${isMedium ? "50MB" : "512MB"} download requests`, t.download_requests, isMedium ? 14 : 129);
}

console.log("\n## S6\n| field | windows | macos | ratio |\n| --- | ---: | ---: | ---: |");
row("pages", s6.pages, 3);
row("objects", s6.objects, 300);
row("page_json_bytes", s6.page_json_bytes, 193343);
row("wall_ms", s6.wall_ms.toFixed(2), 118.37);

console.log("\n## S7\n| field | windows | macos | ratio |\n| --- | ---: | ---: | ---: |");
row("single p50_ms", s7.single_record.p50_ms.toFixed(2), 71.48);
row("single p95_ms", s7.single_record.p95_ms.toFixed(2), 105.15);
row("single mean_ms", s7.single_record.mean_ms.toFixed(2), 75.09);
row("single durable tx total", s7.single_transactions_written.reduce((a, b) => a + b, 0), 10);
row("retry batch ms", s7.retry_batch.wall_ms.toFixed(2), 1496.94);
row("retry per item ms", s7.retry_batch.per_item_ms.toFixed(2), 93.56);
row("retry durable tx", s7.retry_batch.durable_transactions_written, 16);
row("second pass ms", s7.retry_batch.second_pass_ms.toFixed(3), 0.163);

console.log("\n## S3-known (n=3)\n| field | windows | macos | ratio |\n| --- | ---: | ---: | ---: |");
for (const m of s3k.measurements) {
  const key = m.operation;
  const mac = key === "strict_recover" ? 29558.82 : key === "projection_replay_read_only" ? 117.19 : 34180.17;
  row(`${key} p50_ms`, m.distribution.p50_ms.toFixed(2), mac);
  row(`${key} p95_ms`, m.distribution.p95_ms.toFixed(2), key === "strict_recover" ? 31139.99 : key === "projection_replay_read_only" ? 118.56 : 34707.62);
}
console.log("\n## S3-warm (n=3)\n| field | windows | macos | ratio |\n| --- | ---: | ---: | ---: |");
row("warm strict p50_ms", s3w.measurements[0].distribution.p50_ms.toFixed(2), 316.13);
row("warm strict p95_ms", s3w.measurements[0].distribution.p95_ms.toFixed(2), 317.44);
row("materialized files", s3w.materialized_tree.files, 3104);
row("materialized bytes", s3w.materialized_tree.bytes, 33369724);

try {
  const s3_10k = directMarker("s3-10k-direct", "S3-10k");
  console.log("\n## S3-10k (n=2)\n| field | windows | macos | ratio |\n| --- | ---: | ---: | ---: |");
  for (const m of s3_10k.measurements) {
    const key = m.operation;
    const mac = key === "strict_recover" ? 190075.46 : key === "projection_replay_read_only" ? 115.76 : 191599.72;
    row(`${key} p50_ms`, m.distribution.p50_ms.toFixed(2), mac);
    row(`${key} p95_ms`, m.distribution.p95_ms.toFixed(2), key === "strict_recover" ? 202467.61 : key === "projection_replay_read_only" ? 123.56 : 226661.39);
  }
} catch {
  console.log("\n## S3-10k: not available (aborted on this machine; see ABORTED-EVIDENCE.json)");
}
