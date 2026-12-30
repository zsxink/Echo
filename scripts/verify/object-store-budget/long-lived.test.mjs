import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { appendTrial, parseRequests, resumeTrials } from "./long-lived.mjs";
import { parseOptions } from "./options.mjs";
import { root } from "./constants.mjs";

const args = ["--scenario", "long-lived", "--commits", "10000", "--page-kib", "32,64,128,256", "--runs", "3"];

test("T20 selects four distinct supported targets without changing the default scenarios", () => {
  const options = parseOptions(args);
  assert.equal(options.runs, 3);
  assert.equal(options.commits, 10000);
  assert.deepEqual(options.pageKib, [32, 64, 128, 256]);
  assert.equal(parseOptions([]).scenarioSelection.has("long-lived"), false);
  assert.throws(() => parseOptions(["--scenario", "long-lived"]));
  for (const size of ["", "32,32", "32,33", "256,512", "32,"]) {
    assert.throws(() => parseOptions([...args, "--page-kib", size]));
  }
  assert.throws(() => parseOptions([...args, "--scenario", "sustained,long-lived"]));
  assert.throws(() => parseOptions([...args, "--commits", "0"]));
});

test("explicit T20 runs fail closed before build or network when instrumentation is absent", () => {
  const result = spawnSync(process.execPath, ["scripts/verify/object-store-budget.mjs", ...args], {
    cwd: root, env: {}, encoding: "utf8",
  });
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /T20 needs ECHO_T20_PID/);
});

test("proxy accounting checks response codes and rejects malformed samples", () => {
  assert.deepEqual(parseRequests("PUT 200 32767 0\nGET 200 0 32767\nDELETE 204 0 0\n"), {
    total: 3, methods: { PUT: 1, GET: 1, DELETE: 1 }, sent_bytes: 32767, received_bytes: 32767,
  });
  for (const invalid of ["", "GET 404 0 42", "PUT 200 -1 0", "PUT 200 123 0\nmalformed"]) {
    assert.throws(() => parseRequests(invalid));
  }
});

test("resume requires a separate T20 checkpoint", () => {
  assert.throws(() => parseOptions(["--resume-from", "old.json"]));
  assert.throws(() => parseOptions([...args, "--resume-from", "old.json", "--out", "./old.json"]));
  assert.throws(() => parseOptions([...args, "--resume-from", ""]));
  assert.equal(parseOptions(args).resumeFrom, null);
});

function checkpoint(directory) {
  const space = {
    versioning: "Disabled", prefix_blocks_bytes: 4096, local_receipt_bytes: 0,
    max_page_bytes: 200, live_page_bytes: 200, live_index_bytes: 50,
    old_objects: 0, old_page_bytes: 0, old_index_bytes: 0,
  };
  const seed = {
    count: 0, kib: 32, phase: "seed", digest: "0".repeat(64), space,
    prefix: "t20-00000000-0000-4000-8000-000000000001",
  };
  const edit = {
    phase: "edit", count: 1, root_version: 3, digest: "a".repeat(64),
    space: { ...space, local_receipt_bytes: 2, old_objects: 2, old_page_bytes: 200, old_index_bytes: 50 },
  };
  const maintenance = {
    phase: "maintenance", count: 1, digest: edit.digest, deleted: 2, receipts_replayed: 1,
    space: { ...space, local_receipt_bytes: 2 }, reclaimed_logical_bytes: 250,
  };
  const sample = (cpu_ns) => ({ cpu_ns, rss: 100, read_bytes: 1, write_bytes: 2 });
  const before = { client: sample(1), server: sample(2) };
  const after = { client: sample(2), server: sample(3) };
  const path = join(directory, "t20-1-32");
  writeFileSync(path + ".jsonl", [seed, { ...edit, before, after }, { ...maintenance, before, after }]
    .map((row) => JSON.stringify(row)).join("\n"));
  mkdirSync(path + ".receipts");
  writeFileSync(join(path + ".receipts", "1.json"), "{}");
  const cpu = { cpu_ns: 1, rss_end_bytes: 100, read_bytes: 0, write_bytes: 0 };
  const unchanged = { prefix_blocks_bytes: 0, max_page_bytes: 0, live_page_bytes: 0, live_index_bytes: 0 };
  return {
    passed: false, scenario: "long-lived", protocol: 1, runs: 2, page_kib: [32, 64], commits: 1,
    environment: { profile: "release" }, logs_dir: directory,
    trials: [{
      round: 1, kib: 32, seed,
      edits: [{
        ...edit, client: cpu, server: cpu, data_written: 200, index_written: 50, head_written: 10,
        requests: parseRequests("PUT 200 200 0\nPUT 200 50 0\nPUT 200 10 0"),
        delta: { ...unchanged, local_receipt_bytes: 2, old_objects: 2, old_page_bytes: 200, old_index_bytes: 50 },
      }],
      maintenance: {
        ...maintenance, client: cpu, server: cpu, requests: parseRequests("DELETE 204 0 0\nDELETE 204 0 0"),
        delta: { ...unchanged, local_receipt_bytes: 0, old_objects: -2, old_page_bytes: -200, old_index_bytes: -50 },
      },
    }],
  };
}

test("T20 resumes only matching completed trials and keeps checking later rounds", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "t20-test-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const previous = checkpoint(directory);
  const report = { ...previous, trials: [], logs_dir: join(directory, "new") };
  const raw = join(directory, "t20-1-32.jsonl");
  const contents = readFileSync(raw, "utf8");
  writeFileSync(join(directory, "t20-1-64.jsonl"), "incomplete");
  const [trial] = resumeTrials(previous, report);
  appendTrial(report, trial);
  assert.deepEqual(resumeTrials(report, report), [{ ...previous.trials[0], logs_dir: directory }]);
  assert.equal(readFileSync(raw, "utf8"), contents);
  assert.throws(() => appendTrial(report, trial), /duplicate T20 prefix/);
  const different = structuredClone(trial);
  different.seed.prefix = different.seed.prefix.replace(/1$/, "2");
  different.edits[0].digest = "b".repeat(64);
  assert.throws(() => appendTrial(report, different), /different business records/);
  for (const changes of [{ page_kib: [64, 32] }, { commits: 2 }, { runs: 3 }, { environment: { profile: "debug" } }]) {
    assert.throws(() => resumeTrials(previous, { ...report, ...changes }));
  }
  for (const corrupt of [
    (run) => { run.round = 2; },
    (run) => { run.edits[0].requests.methods.PUT = 2; },
    (run) => { run.maintenance.receipts_replayed = 0; },
    (run) => { run.edits[0].delta.old_page_bytes++; },
  ]) {
    const copy = structuredClone(previous);
    corrupt(copy.trials[0]);
    assert.throws(() => resumeTrials(copy, report));
  }
  writeFileSync(raw, contents.split("\n").slice(0, 2).join("\n"));
  assert.throws(() => resumeTrials(previous, report));
  writeFileSync(raw, contents);
  rmSync(join(directory, "t20-1-32.receipts", "1.json"));
  assert.throws(() => resumeTrials(previous, report));
});
