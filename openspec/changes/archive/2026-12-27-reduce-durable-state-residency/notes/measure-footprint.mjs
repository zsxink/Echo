#!/usr/bin/env node
// Measure one running Echo build: the physical footprint of every process that
// belongs to the build, plus the live heap of the main process.
//
// The measurement is a tool, not a gate: it prints what it observed and the
// numbers are copied into the change's notes. Both builds of an A/B run must
// be measured with the same script and the same protocol.
//
// Usage:
//   1. snapshot the process table:  ps -axo pid= > /tmp/pids.txt
//   2. launch the build and let it settle
//   3. measure:  node measure-footprint.mjs --bundle <path/to/Echo.app> \
//                  --pid-file /tmp/pids.txt [--label NAME] \
//                  [--samples N] [--interval SECONDS]
//
// The bundle path finds the main process. The WebKit helpers it spawns live in
// the shared system frameworks, so they are found by subtraction: every process
// that appeared after the snapshot and started within a minute of the main
// process belongs to this build.

import { execFileSync, spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";

function parseArgs(argv) {
  const options = {
    bundle: null,
    label: "build",
    samples: 3,
    interval: 30,
    pidFile: null,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const flag = argv[index];
    const value = argv[index + 1];
    if (flag === "--bundle") {
      options.bundle = value;
    } else if (flag === "--label") {
      options.label = value;
    } else if (flag === "--samples") {
      options.samples = Number(value);
    } else if (flag === "--interval") {
      options.interval = Number(value);
    } else if (flag === "--pid-file") {
      options.pidFile = value;
    } else {
      throw new Error(`unknown argument: ${flag}`);
    }
    index += 1;
  }
  if (!options.bundle) throw new Error("--bundle is required");
  return options;
}

/// Parse a macOS size such as `178.2M` into bytes.
function toBytes(text) {
  const match = /^([0-9.]+)\s*([KMG]?)B?$/.exec(text.trim());
  if (!match) return null;
  const scale = { "": 1, K: 1024, M: 1024 ** 2, G: 1024 ** 3 }[match[2]];
  return Math.round(Number(match[1]) * scale);
}

/// Parse `ps` elapsed time (`MM:SS`, `HH:MM:SS` or `DD-HH:MM:SS`) into seconds.
function elapsedSeconds(text) {
  const parts = text.trim().split("-").pop().split(":").map(Number);
  if (parts.some((part) => Number.isNaN(part))) return null;
  return parts.reduce((total, part) => total * 60 + part, 0);
}

function processTable() {
  const listing = execFileSync("/bin/ps", ["-axo", "pid=,etime=,command="], { encoding: "utf8" });
  const rows = [];
  for (const line of listing.split("\n")) {
    const match = /^\s*(\d+)\s+(\S+)\s+(.*)$/.exec(line);
    if (!match) continue;
    rows.push({
      pid: Number(match[1]),
      elapsed: elapsedSeconds(match[2]),
      command: match[3],
    });
  }
  return rows;
}

/// The processes that belong to this build.
function ownProcesses(bundle, baselinePids) {
  const rows = processTable();
  const main = rows.find((row) => row.command.includes(`${bundle}/Contents/MacOS/`));
  if (!main) throw new Error(`the build is not running: ${bundle}`);
  const window = 60;
  return rows.filter((row) => {
    if (row.pid === main.pid) return true;
    // The WebKit helpers live in the shared system frameworks, so they are
    // found by subtraction: they started with the main process and they did
    // not exist in the snapshot taken before the launch.
    if (!row.command.includes("com.apple.WebKit.")) return false;
    if (baselinePids && baselinePids.has(row.pid)) return false;
    if (row.elapsed === null || main.elapsed === null) return false;
    return Math.abs(row.elapsed - main.elapsed) <= window;
  });
}

function footprint(pid) {
  // `vmmap` reports the footprint on stdout and exits zero; the helper reads
  // the summary rather than parsing its long form.
  const result = spawnSync("/usr/bin/vmmap", ["-summary", String(pid)], {
    encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024,
  });
  const summary = result.stdout ?? "";
  const physical = /Physical footprint:\s+([0-9.]+[KMG]?)/.exec(summary);
  const peak = /Physical footprint \(peak\):\s+([0-9.]+[KMG]?)/.exec(summary);
  return {
    bytes: physical ? toBytes(physical[1]) : null,
    peakBytes: peak ? toBytes(peak[1]) : null,
  };
}

/// The live heap of the main process: the bytes its allocator still holds.
function liveHeap(pid) {
  // `leaks` exits non-zero when it finds leaks, which is the normal state of
  // a long-running app. Its report is read from stdout either way.
  const result = spawnSync("/usr/bin/leaks", [String(pid)], {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
  const report = result.stdout ?? "";
  const summary = /nodes malloced for (\d+) KB/.exec(report);
  const nodes = /: (\d+) nodes malloced/.exec(report);
  return {
    kilobytes: summary ? Number(summary[1]) : null,
    nodes: nodes ? Number(nodes[1]) : null,
  };
}

function sleep(seconds) {
  execFileSync("/bin/sleep", [String(seconds)]);
}

function median(values) {
  const sorted = values.filter((value) => typeof value === "number").sort((a, b) => a - b);
  if (!sorted.length) return null;
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[middle] : Math.round((sorted[middle - 1] + sorted[middle]) / 2);
}

const options = parseArgs(process.argv.slice(2));
const baselinePids = options.pidFile
  ? new Set(
      readFileSync(options.pidFile, "utf8")
        .split("\n")
        .map((line) => line.trim())
        .filter(Boolean)
        .map(Number),
    )
  : null;

const samples = [];
for (let index = 0; index < options.samples; index += 1) {
  const found = ownProcesses(options.bundle, baselinePids);
  const main = found.find((row) => row.command.includes(`${options.bundle}/Contents/MacOS/`));
  const perProcess = found.map((row) => ({ pid: row.pid, ...footprint(row.pid) }));
  const total = perProcess.reduce((sum, row) => sum + (row.bytes ?? 0), 0);
  const mainFootprint = perProcess.find((row) => row.pid === main?.pid) ?? null;
  const heap = main ? liveHeap(main.pid) : { kilobytes: null, nodes: null };
  samples.push({
    at: new Date().toISOString(),
    processCount: found.length,
    pids: perProcess.map((row) => row.pid),
    totalBytes: total,
    mainBytes: mainFootprint?.bytes ?? null,
    mainPeakBytes: mainFootprint?.peakBytes ?? null,
    liveHeapKilobytes: heap.kilobytes,
    liveHeapNodes: heap.nodes,
  });
  process.stdout.write(
    `sample ${index + 1}/${options.samples}: ${found.length} processes, ` +
      `total ${(total / 1e6).toFixed(1)} MB, main ${((mainFootprint?.bytes ?? 0) / 1e6).toFixed(1)} MB, ` +
      `live heap ${heap.kilobytes ?? "?"} KB / ${heap.nodes ?? "?"} nodes\n`,
  );
  if (index + 1 < options.samples) sleep(options.interval);
}

process.stdout.write(`\n=== ${options.label} ===\n`);
process.stdout.write(
  `${JSON.stringify(
    {
      label: options.label,
      bundle: options.bundle,
      samples,
      median: {
        totalBytes: median(samples.map((sample) => sample.totalBytes)),
        mainBytes: median(samples.map((sample) => sample.mainBytes)),
        liveHeapKilobytes: median(samples.map((sample) => sample.liveHeapKilobytes)),
        liveHeapNodes: median(samples.map((sample) => sample.liveHeapNodes)),
      },
    },
    null,
    2,
  )}\n`,
);
