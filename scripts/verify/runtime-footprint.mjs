#!/usr/bin/env node
// Measure the desktop app's runtime footprint and CPU, and judge them against
// thresholds.
//
//   node scripts/verify/runtime-footprint.mjs                       # launch and measure Echo
//   node scripts/verify/runtime-footprint.mjs --pid 1234            # attach to a running app
//   node scripts/verify/runtime-footprint.mjs --json                # machine-readable
//   node scripts/verify/runtime-footprint.mjs --write-baseline b.json
//   node scripts/verify/runtime-footprint.mjs --baseline main.json   # compare
//
// WHAT IS MEASURED
//
//   * Memory: `footprint -p <pid>` → `phys_footprint`, the same number
//     Activity Monitor shows. Also report the main process RSS from ps.
//     This includes resident pages that are eligible for reclamation. Keep
//     it separate from the group footprint to avoid double-counting pages.
//   * CPU: the delta of `ps -o time=` over the sampling window, expressed as
//     a percentage of ONE core.
//
// PROCESS ATTRIBUTION (macOS)
//
// Echo's WebKit helpers are XPC services whose parent is launchd, and macOS
// exposes no shell-level link from an XPC service instance back to the client
// that spawned it. Two attribution strategies are used:
//
//   1. `--pid <pid>` (attach to a running app): candidates are the WebKit
//      service processes whose start time falls inside the window between the
//      app's own start and `--attribution-window` seconds after it.
//   2. default (the script launches the app itself): the WebKit process set is
//      diffed across the launch. Other apps can start WebKit helpers too.
//
// The full candidate list is always printed, so an attribution mistake is
// visible rather than silent.
//
// THRESHOLDS
//
// Thresholds live in `scripts/verify/runtime-footprint-thresholds.json` and are
// per-platform. The 50ms p95 limit in `verify:perf` was calibrated on an
// ubuntu runner and is exceeded on macOS at 10k songs; the same rule applies
// here: judge a change against a same-machine baseline, never against an
// absolute number carried over from another platform.
//
// PLAYING vs PAUSED
//
// macOS gives no shell-level way to ask the app whether its transport is
// running: libmpv is linked into the main process (there is no mpv child
// process) and it keeps the audio file open while paused. An `lsof` probe
// therefore answers "the transport holds a file", which is true for a paused
// player too — treating it as "is playing" would let a paused app satisfy the
// playing CPU budget and pass silently.
//
// The transport signal used instead is liveness: the whole group must burn at
// least TRANSPORT_CPU_FLOOR_PERCENT of one core over the sampling window. A
// paused or stopped app sits near 0.2%, a playing one near 48%. The floor is a
// liveness check, not a proof of playback — a paused app that is busy syncing
// would also read as active — so `--expect playing` additionally requires that
// an audio file is open, and the acceptance runs record the transport state
// confirmed in the UI alongside the numbers.

import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { setTimeout as delay } from "node:timers/promises";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(new URL(".", import.meta.url))), "..");
const THRESHOLDS_PATH = resolve(ROOT, "scripts", "verify", "runtime-footprint-thresholds.json");

function parseArgs(argv) {
  const args = {
    mode: "idle",
    pid: null,
    app: null,
    json: false,
    sampleSeconds: 10,
    attributionWindow: 180,
    settleSeconds: 0,
    baseline: null,
    writeBaseline: null,
    expect: null,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const next = () => argv[(i += 1)];
    switch (arg) {
      case "--mode": args.mode = next(); break;
      case "--pid": args.pid = Number(next()); break;
      case "--app": args.app = next(); break;
      case "--json": args.json = true; break;
      case "--sample-seconds": args.sampleSeconds = Number(next()); break;
      case "--settle-seconds": args.settleSeconds = Number(next()); break;
      case "--attribution-window": args.attributionWindow = Number(next()); break;
      case "--baseline": args.baseline = next(); break;
      case "--write-baseline": args.writeBaseline = next(); break;
      case "--expect": args.expect = next(); break;
      case "--help": case "-h": args.help = true; break;
      default: throw new Error(`unknown argument: ${arg}`);
    }
  }
  if (args.pid !== null && (!Number.isSafeInteger(args.pid) || args.pid <= 0)) {
    throw new Error("--pid must be a positive integer");
  }
  if (!Number.isFinite(args.sampleSeconds) || args.sampleSeconds <= 0) {
    throw new Error("--sample-seconds must be positive");
  }
  return args;
}

function usage() {
  process.stdout.write(
    "usage: runtime-footprint.mjs [--mode idle|playing] [--pid <pid>] [--app <path>]\n" +
    "                           [--json] [--sample-seconds N] [--expect playing|paused]\n" +
    "                           [--baseline <file>] [--write-baseline <file>]\n",
  );
}

function ps(args) {
  const result = spawnSync("ps", args, { encoding: "utf8" });
  if (result.status !== 0) return "";
  return result.stdout;
}

/** Read process names and start times for WebKit attribution. */
function listProcesses() {
  const out = ps(["-axo", "pid=,lstart=,comm="]);
  const rows = [];
  for (const line of out.split("\n")) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    // `lstart` is "Day Mon DD HH:MM:SS YYYY" — five whitespace-separated fields
    // followed by the command. Split on the first five fields.
    const match = trimmed.match(/^(\d+)\s+(\S+\s+\S+\s+\d+\s+\S+\s+\d+)\s+(.*)$/);
    if (!match) continue;
    rows.push({
      pid: Number(match[1]),
      startedAt: Date.parse(match[2]),
      comm: match[3].trim(),
    });
  }
  return rows;
}

const WEBKIT_SERVICES = [
  "com.apple.WebKit.WebContent",
  "com.apple.WebKit.GPU",
  "com.apple.WebKit.Networking",
];

function isWebKitService(comm) {
  const base = comm.split("/").pop();
  return WEBKIT_SERVICES.some((service) => base === service);
}

/**
 * WebKit service instances attributable to the app.
 *
 * `ownPids` is the set of new WebKit processes captured across a launch.
 * Otherwise the window heuristic applies: the instance must have started at
 * or after the app, within `windowSeconds` of it.
 */
function attributeWebKit(processes, main, ownPids, windowSeconds) {
  const webkit = processes.filter((p) => isWebKitService(p.comm));
  const attributed = [];
  const rejected = [];
  for (const candidate of webkit) {
    if (ownPids) {
      if (ownPids.has(candidate.pid)) attributed.push(candidate);
      else rejected.push(candidate);
      continue;
    }
    const deltaSeconds = (candidate.startedAt - main.startedAt) / 1000;
    if (deltaSeconds >= -2 && deltaSeconds <= windowSeconds) attributed.push(candidate);
    else rejected.push(candidate);
  }
  return { attributed, rejected };
}

/** `footprint -p <pid>` → megabytes, or null when it cannot be read. */
function readFootprintMb(pid) {
  const result = spawnSync("footprint", ["-p", String(pid)], { encoding: "utf8" });
  if (result.status !== 0) return null;
  const match = result.stdout.match(/Footprint:\s+([\d.]+)\s*(MB|GB|KB|B)/i);
  if (!match) return null;
  const value = Number(match[1]);
  const unit = match[2].toUpperCase();
  if (unit === "GB") return value * 1024;
  if (unit === "KB") return value / 1024;
  if (unit === "B") return value / (1024 * 1024);
  return value;
}

/** CPU time of a process in seconds (`ps -o time=` → `[[HH:]MM:]SS.ss`). */
function readCpuSeconds(pid) {
  const out = ps(["-o", "time=", "-p", String(pid)]);
  const trimmed = out.trim();
  if (!trimmed) return 0;
  const parts = trimmed.split(":").map((part) => Number(part));
  if (parts.some((part) => !Number.isFinite(part))) return 0;
  return parts.reduce((total, part) => total * 60 + part, 0);
}

/**
 * True when the transport holds an audio file open.
 *
 * Necessary but NOT sufficient for "is playing": libmpv is linked into the
 * main process and keeps the file open across a pause.
 */
function holdsAudioFile(mainPid) {
  const result = spawnSync("lsof", ["-p", String(mainPid)], { encoding: "utf8" });
  if (result.status !== 0) return false;
  return /\.(flac|mp3|m4a|wav|aac|ogg|opus|alac|aiff?)\b/i.test(result.stdout);
}

/**
 * The fraction of one core the whole group must burn over the sampling window
 * before the transport counts as active.
 *
 * A paused or stopped app sits near 0.2% of a core; a playing one near 48%.
 */
const TRANSPORT_CPU_FLOOR_PERCENT = 3;

function collect(processes, main, ownPids, windowSeconds) {
  const { attributed, rejected } = attributeWebKit(processes, main, ownPids, windowSeconds);
  const group = [main, ...attributed];
  return {
    group: group.map((proc) => ({
      pid: proc.pid,
      name: proc.comm.split("/").pop(),
    })),
    rejected: rejected.map((proc) => ({ pid: proc.pid, name: proc.comm.split("/").pop() })),
  };
}

/**
 * Wait until the group's total footprint stops moving.
 *
 * Returns the last per-process readings plus whether the group settled inside
 * the budget. `budgetSeconds === 0` disables waiting entirely.
 */
async function settleFootprint(group, budgetSeconds) {
  const read = () => {
    const footprints = new Map();
    for (const entry of group) {
      const value = readFootprintMb(entry.pid);
      if (value !== null) footprints.set(entry.pid, value);
    }
    return footprints;
  };
  if (budgetSeconds <= 0) {
    return { settled: true, waitedSeconds: 0, footprints: read() };
  }
  const deadline = Date.now() + budgetSeconds * 1000;
  let previous = read();
  let previousTotal = total(previous);
  let waited = 0;
  while (Date.now() < deadline) {
    await delay(3000);
    waited += 3;
    const current = read();
    const currentTotal = total(current);
    const drift =
      previousTotal > 0 ? Math.abs(currentTotal - previousTotal) / previousTotal : 1;
    previous = current;
    previousTotal = currentTotal;
    if (drift < 0.02) {
      return { settled: true, waitedSeconds: waited, footprints: current };
    }
  }
  return { settled: false, waitedSeconds: waited, footprints: previous };
}

function total(footprints) {
  let sum = 0;
  for (const value of footprints.values()) sum += value;
  return sum;
}

async function sampleCpu(pids, seconds) {
  const before = new Map();
  for (const pid of pids) before.set(pid, readCpuSeconds(pid));
  await delay(seconds * 1000);
  const after = new Map();
  for (const pid of pids) after.set(pid, readCpuSeconds(pid));
  const usage = new Map();
  for (const pid of pids) {
    const delta = (after.get(pid) ?? 0) - (before.get(pid) ?? 0);
    usage.set(pid, (delta / seconds) * 100);
  }
  return usage;
}

function loadThresholds() {
  const thresholds = JSON.parse(readFileSync(THRESHOLDS_PATH, "utf8"));
  const platform = process.platform;
  const entry = thresholds[platform];
  if (!entry) throw new Error(`no runtime-footprint thresholds for platform ${platform}`);
  return entry;
}

async function main() {
  let args;
  try {
    args = parseArgs(process.argv.slice(2));
  } catch (error) {
    process.stderr.write(`${error.message}\n`);
    usage();
    process.exit(2);
  }
  if (args.help) {
    usage();
    return;
  }

  const thresholds = loadThresholds();
  let mainProcess;
  let ownPids = null;

  if (args.pid) {
    const processes = listProcesses();
    mainProcess = processes.find((proc) => proc.pid === args.pid) ?? null;
    if (!mainProcess) {
      process.stderr.write(`no process with pid ${args.pid}\n`);
      process.exit(2);
    }
  } else {
    // Launch strategy: diff the WebKit process set across the launch.
    const app = args.app ?? "/Applications/Echo.app/Contents/MacOS/Echo";
    const before = new Set(listProcesses().filter((proc) => isWebKitService(proc.comm)).map((proc) => proc.pid));
    const launch = spawn(app, [], { detached: true, stdio: "ignore" });
    try {
      await once(launch, "spawn");
      launch.unref();
    } catch (error) {
      process.stderr.write(`could not launch ${app}: ${error.message}\n`);
      process.exit(2);
    }
    // Wait for the app's webviews to spawn their service processes.
    await delay(6000);
    const processes = listProcesses();
    mainProcess = processes.find((proc) => proc.pid === launch.pid);
    if (!mainProcess) {
      process.stderr.write(`could not find the Echo main process after launching ${app}\n`);
      process.exit(2);
    }
    ownPids = new Set(
      processes
        .filter((proc) => isWebKitService(proc.comm) && !before.has(proc.pid))
        .map((proc) => proc.pid),
    );
  }

  const processes = listProcesses();
  const { group, rejected } = collect(processes, mainProcess, ownPids, args.attributionWindow);
  const pids = group.map((entry) => entry.pid);

  // A freshly started app churns through a multi-gigabyte transient (the
  // startup projection replay and the object-store catalog build). Judging the
  // footprint before that settles measures the peak, not the steady state, so
  // wait for the total to stop moving before sampling.
  const settle = await settleFootprint(group, args.settleSeconds);
  for (const row of group) row.footprintMb = settle.footprints.get(row.pid) ?? null;

  const audioFileOpen = holdsAudioFile(mainProcess.pid);
  const cpuUsage = await sampleCpu(pids, args.sampleSeconds);
  const rssKiB = Number(ps(["-p", String(mainProcess.pid), "-o", "rss="]).trim());
  if (!(rssKiB > 0) || !settle.footprints.has(mainProcess.pid)) {
    process.stderr.write("Echo exited or its memory could not be measured.\n");
    process.exit(2);
  }
  const mainRssMiB = Number((rssKiB / 1024).toFixed(1));

  const rows = group.map((entry) => ({
    ...entry,
    cpuPercent: Number((cpuUsage.get(entry.pid) ?? 0).toFixed(2)),
  }));
  const totalFootprintMb = Number(
    rows.reduce((total, row) => total + (row.footprintMb ?? 0), 0).toFixed(1),
  );
  const totalCpuPercent = Number(rows.reduce((total, row) => total + row.cpuPercent, 0).toFixed(2));
  // The transport counts as active when the group is visibly alive. An
  // `lsof` probe alone cannot answer this: libmpv keeps the audio file open
  // while the player is paused.
  const transportActive = totalCpuPercent >= TRANSPORT_CPU_FLOOR_PERCENT;
  const playing = transportActive && audioFileOpen;
  const controllableFootprintMb = Number(
    rows
      .filter((row) => row.pid === mainProcess.pid || row.name === "com.apple.WebKit.WebContent")
      .reduce((total, row) => total + (row.footprintMb ?? 0), 0)
      .toFixed(1),
  );

  const report = {
    platform: process.platform,
    mode: args.mode,
    playing,
    transportActive,
    audioFileOpen,
    mainPid: mainProcess.pid,
    mainRssMiB,
    sampleSeconds: args.sampleSeconds,
    settled: settle.settled,
    settleWaitedSeconds: settle.waitedSeconds,
    processes: rows,
    unattributedWebKit: rejected,
    totalFootprintMb,
    controllableFootprintMb,
    totalCpuPercent,
  };

  if (args.writeBaseline) {
    writeFileSync(args.writeBaseline, `${JSON.stringify(report, null, 2)}\n`);
    process.stdout.write(`baseline written to ${args.writeBaseline}\n`);
    return;
  }

  if (args.baseline) {
    const baseline = JSON.parse(readFileSync(args.baseline, "utf8"));
    report.comparison = {
      baselineFile: args.baseline,
      mainRssDeltaMiB: Number.isFinite(baseline.mainRssMiB)
        ? Number((mainRssMiB - baseline.mainRssMiB).toFixed(1))
        : null,
      footprintDeltaMb: Number((totalFootprintMb - baseline.totalFootprintMb).toFixed(1)),
      cpuDeltaPercent: Number((totalCpuPercent - baseline.totalCpuPercent).toFixed(2)),
      cpuReductionPercent:
        baseline.totalCpuPercent > 0
          ? Number((((baseline.totalCpuPercent - totalCpuPercent) / baseline.totalCpuPercent) * 100).toFixed(2))
          : null,
      footprintReductionPercent:
        baseline.totalFootprintMb > 0
          ? Number((((baseline.totalFootprintMb - totalFootprintMb) / baseline.totalFootprintMb) * 100).toFixed(2))
          : null,
    };
  }

  if (args.json) {
    process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
  } else {
    process.stdout.write(
      `\nEcho runtime footprint — mode=${report.mode} playing=${report.playing} ` +
        `transportActive=${report.transportActive} audioFileOpen=${report.audioFileOpen} pid=${report.mainPid}\n\n`,
    );
    process.stdout.write("  pid      process                          footprint      cpu\n");
    for (const row of rows) {
      const footprint = row.footprintMb === null ? "n/a" : `${row.footprintMb.toFixed(1)} MB`;
      process.stdout.write(
        `  ${String(row.pid).padEnd(8)} ${row.name.padEnd(32)} ${footprint.padEnd(14)} ${row.cpuPercent.toFixed(2)}%\n`,
      );
    }
    process.stdout.write(
      `\n  main process RSS     ${mainRssMiB.toFixed(1)} MiB\n` +
      `  total footprint      ${totalFootprintMb.toFixed(1)} MB (controllable ${controllableFootprintMb.toFixed(1)} MB)\n` +
      `  total cpu            ${totalCpuPercent.toFixed(2)}% of one core\n`,
    );
    if (report.unattributedWebKit.length > 0) {
      process.stdout.write(
        `  not attributed       ${report.unattributedWebKit.map((entry) => `${entry.pid}:${entry.name}`).join(", ")}\n`,
      );
    }
  }

  // --- judgment -------------------------------------------------------
  const errors = [];
  const warnings = [];

  if (args.expect === "playing" && !playing) {
    errors.push(
      `expected the app to be playing, but the group used only ${totalCpuPercent.toFixed(2)}% of a core` +
        `${audioFileOpen ? " (an audio file is open, so the transport is paused or stopped)" : " (no audio file is open)"}`,
    );
  }
  if (args.expect === "paused" && transportActive) {
    errors.push(
      `expected the app to be paused, but the group used ${totalCpuPercent.toFixed(2)}% of a core`,
    );
  }

  if (args.mode === "idle") {
    if (totalFootprintMb > thresholds.idleTotalMbFallback) {
      errors.push(
        `idle footprint ${totalFootprintMb.toFixed(1)} MB exceeds the fallback budget ${thresholds.idleTotalMbFallback} MB`,
      );
    } else if (totalFootprintMb > thresholds.idleTotalMbTarget) {
      warnings.push(
        `idle footprint ${totalFootprintMb.toFixed(1)} MB is above the ${thresholds.idleTotalMbTarget} MB target but within the ${thresholds.idleTotalMbFallback} MB fallback`,
      );
    }
    if (controllableFootprintMb > thresholds.controllableFootprintMbFallback) {
      errors.push(
        `controllable footprint ${controllableFootprintMb.toFixed(1)} MB exceeds the fallback budget ${thresholds.controllableFootprintMbFallback} MB`,
      );
    } else if (controllableFootprintMb > thresholds.controllableFootprintMbTarget) {
      warnings.push(
        `controllable footprint ${controllableFootprintMb.toFixed(1)} MB is above the ${thresholds.controllableFootprintMbTarget} MB target but within the ${thresholds.controllableFootprintMbFallback} MB fallback`,
      );
    }
  }

  if (args.mode === "playing") {
    // The CPU budget must never be satisfied vacuously: a paused or stopped
    // app uses almost nothing, which is under any budget. A playing-mode run
    // that did not observe an active transport is a failed measurement, not a
    // good one.
    if (!transportActive) {
      errors.push(
        `a playing-mode run needs an active transport, but the group used only ${totalCpuPercent.toFixed(2)}% of a core` +
          `${audioFileOpen ? " (an audio file is open, so the transport is paused or stopped)" : " (no audio file is open)"}` +
          "; re-run with the transport actually running",
      );
    }
    if (totalCpuPercent > thresholds.playingCpuPercent) {
      errors.push(
        `playing cpu ${totalCpuPercent.toFixed(2)}% exceeds the budget ${thresholds.playingCpuPercent}%`,
      );
    }
  }

  if (report.comparison?.cpuReductionPercent !== null && report.comparison?.cpuReductionPercent !== undefined) {
    if (report.comparison.cpuReductionPercent < thresholds.cpuReductionPercent) {
      errors.push(
        `cpu reduction ${report.comparison.cpuReductionPercent}% is below the required ${thresholds.cpuReductionPercent}%`,
      );
    }
  }

  const diagnostics = args.json ? process.stderr : process.stdout;
  for (const warning of warnings) diagnostics.write(`warning: ${warning}\n`);
  if (!report.settled) {
    diagnostics.write(
      `warning: the footprint did not settle within ${args.settleSeconds}s; ` +
      "the numbers describe a transient state, not a steady state\n",
    );
  }
  if (errors.length > 0) {
    for (const error of errors) process.stderr.write(`error: ${error}\n`);
    process.exitCode = 1;
  }
}

await main();
