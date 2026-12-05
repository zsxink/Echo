#!/usr/bin/env node
// Direct measurement helper for scenarios that exceed the repo runner's
// hard-coded 60-minute per-command timeout (notably S3-10k on Windows).
// Mirrors scripts/verify/run-lan-sync-baseline.mjs output fields. It only
// orchestrates an existing cargo test; it does not modify product code.
//
// Usage:
//   node scripts/verify/windows-baseline/run-direct.mjs \
//     --id S3-10k --out .tmp/lan-sync-baseline/s3-10k-direct \
//     --env "ECHO_SYNC_PERF_COMMITS=142;ECHO_SYNC_PERF_RECORDS=70;..." \
//     -- cargo test -p echo-core --test lan_sync_durability_performance \
//        --release -- --ignored --nocapture --test-threads=1
//
// Environment pairs are separated by `;` (values may contain commas, e.g.
// ECHO_SYNC_PERF_ONLY=strict,read_only,materialize).
import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const args = process.argv.slice(2);
const option = (name, fallback) => {
  const i = args.indexOf(`--${name}`);
  return i >= 0 && args[i + 1] ? args[i + 1] : fallback;
};
const id = option("id", null);
const out = option("out", null);
const envSpec = option("env", "");
const sep = args.indexOf("--");
if (!id || !out || sep < 0) {
  throw new Error("usage: --id ID --out DIR [--env A=B;C=D] -- command ...");
}
const command = args.slice(sep + 1);
const env = {};
for (const pair of envSpec.split(";").filter(Boolean)) {
  const eq = pair.indexOf("=");
  if (eq <= 0) throw new Error(`invalid env pair ${pair}`);
  env[pair.slice(0, eq)] = pair.slice(eq + 1);
}

mkdirSync(out, { recursive: true });
const started = Date.now();
const result = spawnSync(command[0], command.slice(1), {
  env: { ...process.env, ...env },
  encoding: "utf8",
  timeout: 3 * 60 * 60 * 1000,
  maxBuffer: 256 * 1024 * 1024,
});
const wall_ms = Date.now() - started;
const stdout = result.stdout ?? "";
const stderr = result.stderr ?? "";
const markers = stdout
  .split("\n")
  .filter((line) => line.includes("ECHO_SYNC_PERF "))
  .map((line) => JSON.parse(line.slice(line.indexOf("ECHO_SYNC_PERF ") + "ECHO_SYNC_PERF ".length)));

const raw = {
  command,
  env,
  status: result.status,
  signal: result.signal,
  wall_ms,
  stdout,
  stderr,
  profile: "release",
  scenario: id,
  stats: { real_s: null, user_s: null, system_s: null, max_rss_bytes: null },
  markers,
  loopback: null,
  direct_runner:
    "scripts/verify/run-lan-sync-baseline.mjs has a 60-minute per-command timeout; this command exceeded it, so the same cargo test was invoked directly with identical env",
};
writeFileSync(join(out, `${id}.log`), stdout + "\n--- stderr ---\n" + stderr);
writeFileSync(join(out, `${id}.json`), JSON.stringify(raw, null, 2));
console.log(`${id}: exit=${result.status} wall=${(wall_ms / 1000).toFixed(1)}s markers=${markers.length}`);
if (result.error) throw result.error;
process.exitCode = result.status === 0 ? 0 : 1;
