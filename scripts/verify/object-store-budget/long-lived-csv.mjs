// Recreate the checked-in T20 measurements without credentials or object keys.
// node scripts/verify/object-store-budget/long-lived-csv.mjs > measurements.csv
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { root } from "./constants.mjs";

const path = process.argv[2] ?? join(root, "artifacts", "object-store-long-lived.json");
const report = JSON.parse(readFileSync(path, "utf8"));
assert(report.passed && report.scenario === "long-lived");
assert.equal(report.commits, 10_000);
assert.deepEqual(report.page_kib, [32, 64, 128, 256]);
assert(report.runs >= 3);
assert.equal(report.trials.length, report.runs * report.page_kib.length);
const seen = new Set();
let reference;
const rows = [];
for (const { round, kib, seed, edits, maintenance } of report.trials) {
  assert(report.page_kib.includes(kib) && round >= 1 && round <= report.runs);
  const trial = round + "/" + kib;
  assert(!seen.has(trial));
  seen.add(trial);
  assert.equal(edits.length, 10);
  const digests = [seed, ...edits, maintenance].map((row) => row.digest);
  reference ??= digests;
  assert.deepEqual(digests, reference);
  assert.equal(edits.at(-1).root_version, 10002);
  assert.equal(maintenance.receipts_replayed, 10000);
  assert.equal(maintenance.deleted, 20000);
  for (const row of [...edits, maintenance]) {
    const { space, delta, requests, client, server } = row;
    rows.push({
      round, kib, phase: row.phase, count: row.count, digest: row.digest,
      wall_ms: row.wall_ms, requests: requests.total, sent_B: requests.sent_bytes,
      received_B: requests.received_bytes, client_cpu_ns: client.cpu_ns, server_cpu_ns: server.cpu_ns,
      client_read_B: client.read_bytes, client_write_B: client.write_bytes,
      server_read_B: server.read_bytes, server_write_B: server.write_bytes,
      data_written_B: row.data_written ?? "", index_written_B: row.index_written ?? "",
      root_written_B: row.head_written ?? "", live_page_B: space.live_page_bytes,
      live_index_B: space.live_index_bytes, old_page_B: space.old_page_bytes,
      old_index_B: space.old_index_bytes, receipt_B: space.local_receipt_bytes,
      bucket_history_B: space.bucket_history_bytes, prefix_blocks_B: space.prefix_blocks_bytes,
      local_blocks_B: space.local_blocks_bytes, delta_live_page_B: delta.live_page_bytes,
      delta_live_index_B: delta.live_index_bytes, delta_old_page_B: delta.old_page_bytes,
      delta_old_index_B: delta.old_index_bytes, delta_receipt_B: delta.local_receipt_bytes,
      delta_bucket_history_B: delta.bucket_history_bytes,
      delta_prefix_blocks_B: delta.prefix_blocks_bytes, delta_local_blocks_B: delta.local_blocks_bytes,
    });
  }
}
console.log(Object.keys(rows[0]).join(","));
for (const row of rows) console.log(Object.values(row).join(","));
