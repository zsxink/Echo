// T20 runs serially, with one fresh release process and one unique RustFS
// prefix per trial. Only the timed RPCs enter phase totals. Recovery checks,
// version inventories and allocated-block measurements run outside them.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  closeSync, existsSync, openSync, readdirSync, readFileSync, readSync,
  realpathSync, renameSync, statSync, writeFileSync,
} from "node:fs";
import { join, relative, resolve } from "node:path";
import { environmentInfo } from "./environment.mjs";
import { root } from "./constants.mjs";
import { buildTestBinary } from "./process.mjs";

function diff(a, b, key) {
  assert(Number.isSafeInteger(a[key]) && Number.isSafeInteger(b[key]), "missing counter " + key);
  return b[key] - a[key];
}

function processDelta(a, b) {
  const out = { rss_end_bytes: b.rss };
  for (const key of ["cpu_ns", "read_bytes", "write_bytes"]) {
    out[key] = diff(a, b, key);
    assert(out[key] >= 0, "process counter regressed");
  }
  assert(out.cpu_ns > 0 && out.rss_end_bytes > 0, "invalid process sample");
  return out;
}

export function parseRequests(log) {
  const out = { total: 0, methods: {}, sent_bytes: 0, received_bytes: 0 };
  for (const line of log.trim().split("\n")) {
    const match = /^(GET|HEAD|PUT|DELETE) 2\d\d (\d+) (\d+)$/.exec(line);
    assert(match, "missing or unsuccessful request in isolated proxy log");
    const [, method, sent, received] = match;
    out.methods[method] = (out.methods[method] ?? 0) + 1;
    out.total++;
    out.sent_bytes += Number(sent);
    out.received_bytes += Number(received);
  }
  return out;
}

function requests(before, after) {
  const size = diff(before, after, "access_offset");
  assert(size > 0 && size <= 128 * 1024 * 1024);
  const fd = openSync(process.env.ECHO_T20_ACCESS_LOG, "r");
  try {
    const bytes = Buffer.alloc(size);
    assert.equal(readSync(fd, bytes, 0, size, before.access_offset), size);
    return parseRequests(bytes.toString("ascii"));
  } finally {
    closeSync(fd);
  }
}

function interval(prev, row, kib, counts) {
  const { before, after, ...result } = row;
  result.client = processDelta(before.client, after.client);
  result.server = processDelta(before.server, after.server);
  result.requests = counts;
  const methods = Object.entries(counts.methods);
  assert(methods.every(([key, n]) => ["GET", "HEAD", "PUT", "DELETE"].includes(key) &&
    Number.isSafeInteger(n) && n > 0));
  assert.equal(counts.total, methods.reduce((total, [, n]) => total + n, 0));
  for (const n of [counts.sent_bytes, counts.received_bytes]) assert(Number.isSafeInteger(n) && n >= 0);
  result.delta = {};
  for (const key of Object.keys(row.space)) {
    if (key !== "versioning") result.delta[key] = diff(prev.space, row.space, key);
  }
  assert(row.space.max_page_bytes <= kib * 1024 && row.space.prefix_blocks_bytes > 0);
  assert.equal(row.space.versioning, prev.space.versioning);
  if (row.phase === "edit") {
    const commits = row.count - prev.count;
    assert.equal(row.root_version, row.count + 2);
    assert.equal(result.delta.old_objects, 2 * commits);
    assert(result.delta.local_receipt_bytes > 0 && result.delta.old_page_bytes > 0);
    assert.equal(result.requests.methods.PUT, 3 * commits);
    assert.equal(result.requests.total, 3 * commits);
    // A one-record edit changes exactly one immutable data page and its index.
    result.data_written = result.delta.live_page_bytes + result.delta.old_page_bytes;
    result.index_written = result.delta.live_index_bytes + result.delta.old_index_bytes;
    result.head_written = result.requests.sent_bytes - result.data_written - result.index_written;
    assert(result.head_written > 0);
  } else {
    assert.equal(row.phase, "maintenance");
    assert.equal(row.count, prev.count);
    assert.equal(row.deleted, prev.space.old_objects);
    assert.equal(row.deleted, result.requests.methods.DELETE);
    assert.equal(row.receipts_replayed, row.count);
    assert.equal(row.digest, prev.digest);
    assert.equal(row.space.old_objects, 0);
    assert.equal(result.delta.local_receipt_bytes, 0);
    assert.equal(row.reclaimed_logical_bytes, prev.space.old_page_bytes + prev.space.old_index_bytes);
  }
  return result;
}

function trial(binary, options, runDir, round, kib) {
  const path = join(runDir, `t20-${round}-${kib}.jsonl`);
  const result = spawnSync(binary, ["--ignored", "--exact", "long_lived", "--nocapture"], {
    cwd: root, stdio: "inherit",
    env: { ...process.env, ECHO_T20_OUT: path, ECHO_T20_COMMITS: String(options.commits), ECHO_T20_KIB: String(kib) },
  });
  if (result.error) throw result.error;
  assert.equal(result.status, 0, `T20 failed (round ${round}, ${kib} KiB, ${result.signal ?? result.status})`);
  return readTrial(path, options, round, kib);
}

function readTrial(path, options, round, kib, saved) {
  const rows = readFileSync(path, "utf8").trim().split("\n").map((s) => JSON.parse(s));
  assert.equal(rows.length, Math.ceil(options.commits / 1000) + 2);
  const seed = rows[0];
  assert.equal(seed.phase, "seed");
  assert.equal(seed.kib, kib);
  assert.equal(seed.count, 0);
  assert.match(seed.prefix, /^t20-[0-9a-f-]{36}$/);
  for (const row of rows) assert.match(row.digest, /^[0-9a-f]{64}$/);
  // The temporary proxy is gone on resume. Reuse only its aggregated counters,
  // and recompute every derived sample from the original Rust JSONL.
  const counts = (row, previous) => saved ? previous.requests : requests(row.before, row.after);
  const edits = rows.slice(1, -1).map((row, index) => {
    assert.equal(row.phase, "edit");
    assert.equal(row.count, Math.min(options.commits, 1000 * (index + 1)));
    return interval(rows[index], row, kib, counts(row, saved?.edits[index]));
  });
  assert.equal(rows.at(-1).phase, "maintenance");
  const maintenance = interval(rows.at(-2), rows.at(-1), kib, counts(rows.at(-1), saved?.maintenance));
  return { round, kib, seed, edits, maintenance };
}

// Only fully checked trials are checkpoints. A partial JSONL or receipt directory
// from an interrupted process is never appended to or used as a completed trial.
export function resumeTrials(previous, report) {
  assert.equal(previous.passed, false, "expected an unfinished T20 report");
  for (const key of ["scenario", "protocol", "commits", "runs", "page_kib"]) {
    assert.deepEqual(previous[key], report[key], `T20 resume mismatch: ${key}`);
  }
  for (const [key, value] of Object.entries(report.environment)) {
    if (key !== "generated_at") assert.equal(previous.environment[key], value, `T20 environment changed: ${key}`);
  }
  const width = report.page_kib.length;
  assert(previous.trials.length > 0 && previous.trials.length < report.runs * width);
  return previous.trials.map(({ logs_dir = previous.logs_dir, ...saved }, index) => {
    const round = Math.floor(index / width) + 1;
    const kib = report.page_kib[index % width];
    assert.equal(saved.round, round);
    assert.equal(saved.kib, kib);
    const base = resolve(root, logs_dir, `t20-${round}-${kib}`);
    const trial = readTrial(base + ".jsonl", report, round, kib, saved);
    assert.deepEqual(trial, saved, "T20 report differs from original samples");
    assert.equal(readdirSync(base + ".receipts").length, report.commits);
    let receiptBytes = 0;
    for (let seq = 1; seq <= report.commits; seq++) {
      const file = statSync(join(base + ".receipts", seq + ".json"));
      assert(file.isFile() && file.size > 0);
      receiptBytes += file.size;
    }
    assert.equal(receiptBytes, trial.maintenance.space.local_receipt_bytes);
    return { ...trial, logs_dir };
  });
}

export function appendTrial(report, run) {
  assert(!report.trials.some((existing) => existing.seed.prefix === run.seed.prefix), "duplicate T20 prefix");
  const digests = (trial) => [trial.seed, ...trial.edits, trial.maintenance].map((row) => row.digest);
  if (report.trials.length) {
    assert.deepEqual(digests(run), digests(report.trials[0]), "different business records across targets or rounds");
  }
  report.trials.push(run);
}

export function runLongLived(options, runDir) {
  for (const key of ["ECHO_T20_PID", "ECHO_T20_BUCKET_DIR", "ECHO_T20_ACCESS_LOG", "ECHO_SYNC_ENDPOINT"]) {
    assert(process.env[key], `T20 needs ${key} from the isolated RustFS environment`);
  }
  const report = {
    scenario: "long-lived", protocol: 1, command: process.argv.slice(2),
    environment: environmentInfo(options), logs_dir: relative(root, runDir),
    commits: options.commits, page_kib: options.pageKib, runs: options.runs, trials: [], passed: false,
  };
  console.log(`T20 logs: ${runDir}`);
  if (options.resumeFrom) {
    assert(!existsSync(options.out) || realpathSync(options.resumeFrom) !== realpathSync(options.out),
      "T20 source and output must be distinct");
    const previous = JSON.parse(readFileSync(options.resumeFrom, "utf8"));
    for (const run of resumeTrials(previous, report)) appendTrial(report, run);
    report.resumed = { trials: report.trials.length, generated_at: previous.environment.generated_at };
    console.log(`T20 verified ${report.trials.length} complete trials from previous report`);
  }
  const binary = buildTestBinary(options, "long_lived", "echo-object-store");
  const save = () => {
    const temporary = options.out + "." + process.pid + ".tmp";
    writeFileSync(temporary, JSON.stringify(report, null, 2) + "\n", { flag: "wx" });
    renameSync(temporary, options.out);
  };
  save();
  const total = options.runs * options.pageKib.length;
  for (let index = report.trials.length; index < total; index++) {
    const round = Math.floor(index / options.pageKib.length) + 1;
    const kib = options.pageKib[index % options.pageKib.length];
    console.log(`T20 round ${round}/${options.runs}, ${kib} KiB`);
    appendTrial(report, trial(binary, options, runDir, round, kib));
    report.passed = report.trials.length === total;
    save();
  }
  console.log(`T20 passed: ${report.trials.length} isolated trials, ${options.out}`);
}
