#!/usr/bin/env node
// Run the LAN sync performance baseline on the current machine.
//
// Measurement-only: every scenario builds private temp libraries through the
// repository's test-only fixtures, never a user library. Raw output, parsed
// markers and `/usr/bin/time -l` stats are written below `.tmp/lan-sync-baseline/`.
//
// Examples:
//   node scripts/verify/run-lan-sync-baseline.mjs --profile release
//   node scripts/verify/run-lan-sync-baseline.mjs --profile both --scenario S2,S7
//   node scripts/verify/run-lan-sync-baseline.mjs --quick
//
// Environment knobs are passed through to the tests; see docs/verification/
// lan-sync-performance-baseline-YYYY-MM-DD.md for the full matrix.

import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { hostname, platform, release } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const args = process.argv.slice(2);
const option = (name, fallback) => {
  const index = args.indexOf(`--${name}`);
  return index >= 0 && args[index + 1] ? args[index + 1] : fallback;
};
const has = (name) => args.includes(`--${name}`);

const profileOption = option("profile", "release");
const profiles =
  profileOption === "both" ? ["release", "debug"] : [profileOption];
if (!profiles.every((profile) => profile === "release" || profile === "debug")) {
  throw new Error(`unsupported --profile ${profileOption}`);
}
const quick = has("quick");
const selected = new Set(
  option("scenario", "all")
    .split(",")
    .map((value) => value.trim())
    .filter(Boolean),
);
const include = (id) => selected.has("all") || selected.has(id);

const stamp = new Date().toISOString().replace(/[:.]/g, "-");
const outputRoot = option(
  "out",
  join(root, ".tmp", "lan-sync-baseline", stamp),
);
mkdirSync(outputRoot, { recursive: true });

function systemValue(command) {
  const result = spawnSync(command[0], command.slice(1), { encoding: "utf8" });
  return result.status === 0 ? result.stdout.trim() : null;
}

const environment = {
  platform: platform(),
  release: release(),
  hostname: hostname(),
  arch: process.arch,
  node: process.version,
  os_version: systemValue(["sw_vers", "-productVersion"]),
  kernel: systemValue(["uname", "-r"]),
  cpu: systemValue(["sysctl", "-n", "machdep.cpu.brand_string"]),
  cpu_count: systemValue(["sysctl", "-n", "hw.ncpu"]),
  memory_bytes: systemValue(["sysctl", "-n", "hw.memsize"]),
  cargo: systemValue(["cargo", "--version"]),
  git_head: systemValue(["git", "rev-parse", "HEAD"]),
  git_branch: systemValue(["git", "branch", "--show-current"]),
  git_dirty: systemValue(["git", "status", "--porcelain"]) !== "",
  generated_at: new Date().toISOString(),
};

// Loopback byte counters in the spirit of `netstat -ib`: good enough to show
// whether an idle sync loop moves any bytes at all. Other processes can also
// use loopback, so the report must treat this as an upper bound, not exclusive
// attribution.
function loopbackCounters() {
  if (platform() === "darwin") {
    const result = spawnSync("netstat", ["-ibn"], { encoding: "utf8", timeout: 5_000 });
    if (result.status !== 0) return null;
    const line = result.stdout
      .split("\n")
      .find((value) => value.startsWith("lo0 ") && value.includes("<Link#"));
    if (!line) return null;
    const fields = line.trim().split(/\s+/);
    const numbers = fields.filter((value) => /^\d+$/.test(value));
    // Name Mtu Network Address Ipkts Ierrs Ibytes Opkts Oerrs Obytes Coll.
    // `<Link#1>` and the empty address column are non-numeric, so the numeric
    // fields are [Mtu, Ipkts, Ierrs, Ibytes, Opkts, Oerrs, Obytes, Coll].
    return {
      input_bytes: Number(numbers[3]),
      output_bytes: Number(numbers[6]),
      raw: line.trim(),
    };
  }
  if (platform() === "linux") {
    // /proc/net/dev: iface: rx_bytes ... (field 0) ... tx_bytes (field 8)
    const line = readFileSync("/proc/net/dev", "utf8")
      .split("\n")
      .find((value) => value.trimStart().startsWith("lo:"));
    if (!line) return null;
    const numbers = line
      .split(":")[1]
      .trim()
      .split(/\s+/)
      .map(Number);
    return {
      input_bytes: numbers[0],
      output_bytes: numbers[8],
      raw: line.trim(),
    };
  }
  return null;
}

function loopbackDelta(before, after) {
  if (!before || !after) return null;
  return {
    input_bytes: after.input_bytes - before.input_bytes,
    output_bytes: after.output_bytes - before.output_bytes,
  };
}

function run(command, extraEnv = {}, timeout = 60 * 60 * 1000) {
  const started = Date.now();
  const result = spawnSync(command[0], command.slice(1), {
    cwd: root,
    env: { ...process.env, ...extraEnv },
    encoding: "utf8",
    timeout,
    maxBuffer: 256 * 1024 * 1024,
  });
  if (result.error) throw result.error;
  return {
    command,
    env: extraEnv,
    status: result.status,
    signal: result.signal,
    wall_ms: Date.now() - started,
    stdout: result.stdout ?? "",
    stderr: result.stderr ?? "",
  };
}

function build(profile, packages) {
  for (const packageSpec of packages) {
    const profileArgs = profile === "release" ? ["--release"] : [];
    const result = run(
      ["cargo", "test", ...packageSpec, ...profileArgs, "--no-run"],
      {},
      30 * 60 * 1000,
    );
    if (result.status !== 0) {
      throw new Error(
        `build failed: ${packageSpec.join(" ")} (${profile})\n${result.stdout}\n${result.stderr}`,
      );
    }
  }
}

function clockSeconds(text) {
  const parts = text.trim().split(":").map(Number);
  if (parts.length === 3) return parts[0] * 3600 + parts[1] * 60 + parts[2];
  if (parts.length === 2) return parts[0] * 60 + parts[1];
  return parts[0];
}

function timeStats(stderr) {
  // macOS `/usr/bin/time -l` prints "X.XX real  Y.YY user  Z.ZZ sys" plus
  // "maximum resident set size" in bytes. GNU `/usr/bin/time -v` prints
  // labeled lines and RSS in kibibytes.
  const bsd = stderr.match(/([\d.]+)\s+real\s+([\d.]+)\s+user\s+([\d.]+)\s+sys/i);
  if (bsd) {
    // BSD `/usr/bin/time -l` prints the number *before* the label, e.g.
    // "154648576  maximum resident set size". Keep the match on one line:
    // `\s` would otherwise swallow the newline and capture the next line's 0.
    const maxRss = stderr.match(/(\d+)[ \t]+maximum resident set size/i)?.[1];
    return {
      real_s: Number(bsd[1]),
      user_s: Number(bsd[2]),
      system_s: Number(bsd[3]),
      max_rss_bytes: maxRss ? Number(maxRss) : null,
    };
  }
  const elapsed = stderr.match(/Elapsed \(wall clock\) time[^:]*:\s*(.+)/);
  const user = stderr.match(/User time \(seconds\):\s*([\d.]+)/);
  const system = stderr.match(/System time \(seconds\):\s*([\d.]+)/);
  const maxRss = stderr.match(/Maximum resident set size \(kbytes\):\s*(\d+)/);
  if (!elapsed && !user && !system && !maxRss) {
    return { real_s: null, user_s: null, system_s: null, max_rss_bytes: null };
  }
  return {
    real_s: elapsed ? clockSeconds(elapsed[1]) : null,
    user_s: user ? Number(user[1]) : null,
    system_s: system ? Number(system[1]) : null,
    max_rss_bytes: maxRss ? Number(maxRss[1]) * 1024 : null,
  };
}

function markers(stdout) {
  return stdout
    .split("\n")
    .filter((line) => line.includes("ECHO_SYNC_PERF "))
    .map((line) => JSON.parse(line.slice(line.indexOf("ECHO_SYNC_PERF ") + "ECHO_SYNC_PERF ".length)));
}

const scenarios = [
  {
    id: "S8",
    packages: [["-p", "echo-core", "--test", "lan_sync_path_microbench"]],
    testArgs: ["--ignored", "--nocapture", "--test-threads=1"],
    env: {
      ECHO_SYNC_PERF_ITERATIONS: quick ? "200" : "2000",
    },
  },
  {
    id: "S3-known",
    packages: [["-p", "echo-core", "--test", "lan_sync_durability_performance"]],
    testArgs: ["--ignored", "--nocapture", "--test-threads=1"],
    env: {
      ECHO_SYNC_PERF_COMMITS: "142",
      ECHO_SYNC_PERF_RECORDS: "10",
      ECHO_SYNC_PERF_RECORD_PAD_BYTES: "11000",
      ECHO_SYNC_PERF_SAMPLES: quick ? "1" : "3",
      ECHO_SYNC_PERF_SCALE: "known-1.7k",
      ECHO_SYNC_PERF_ONLY: "strict,read_only,materialize",
    },
  },
  {
    // Strict recovery over an already-materialized tree: separates the byte
    // audit from the one-time materialization of the journal suffix.
    id: "S3-warm",
    packages: [["-p", "echo-core", "--test", "lan_sync_durability_performance"]],
    testArgs: ["--ignored", "--nocapture", "--test-threads=1"],
    env: {
      ECHO_SYNC_PERF_COMMITS: "142",
      ECHO_SYNC_PERF_RECORDS: "10",
      ECHO_SYNC_PERF_RECORD_PAD_BYTES: "11000",
      ECHO_SYNC_PERF_SAMPLES: quick ? "1" : "3",
      ECHO_SYNC_PERF_SCALE: "known-1.7k-warm",
      ECHO_SYNC_PERF_ONLY: "warm_strict",
    },
  },
  {
    id: "S3-10k",
    packages: [["-p", "echo-core", "--test", "lan_sync_durability_performance"]],
    testArgs: ["--ignored", "--nocapture", "--test-threads=1"],
    env: {
      ECHO_SYNC_PERF_COMMITS: "142",
      ECHO_SYNC_PERF_RECORDS: "70",
      ECHO_SYNC_PERF_SAMPLES: quick ? "1" : "2",
      ECHO_SYNC_PERF_SCALE: "near-linear-10k",
      ECHO_SYNC_PERF_ONLY: "strict,read_only,materialize",
    },
    skip: quick,
  },
  {
    id: "S3-warm-10k",
    packages: [["-p", "echo-core", "--test", "lan_sync_durability_performance"]],
    testArgs: ["--ignored", "--nocapture", "--test-threads=1"],
    env: {
      ECHO_SYNC_PERF_COMMITS: "142",
      ECHO_SYNC_PERF_RECORDS: "70",
      ECHO_SYNC_PERF_SAMPLES: "1",
      ECHO_SYNC_PERF_SCALE: "near-linear-10k-warm",
      ECHO_SYNC_PERF_ONLY: "warm_strict",
    },
    skip: quick,
  },
  {
    id: "S1",
    packages: [["-p", "echo-app", "--bin", "Echo"]],
    testArgs: ["--ignored", "--nocapture", "--test-threads=1", "performance::idle_cpu_benchmark"],
    env: { ECHO_SYNC_PERF_IDLE_SECONDS: quick ? "5" : "60" },
  },
  {
    // Host role: the production host loop runs one cycle per 10 s fallback
    // timeout. This covers the role the spec's idle threshold also applies to.
    id: "S1-host",
    packages: [["-p", "echo-app", "--bin", "Echo"]],
    testArgs: ["--ignored", "--nocapture", "--test-threads=1", "performance::host_idle_benchmark"],
    env: { ECHO_SYNC_PERF_IDLE_SECONDS: quick ? "5" : "60" },
  },
  {
    id: "S2",
    packages: [["-p", "echo-app", "--bin", "Echo"]],
    testArgs: ["--ignored", "--nocapture", "--test-threads=1", "performance::caught_up_cycle_benchmark"],
    env: { ECHO_SYNC_PERF_SAMPLES: quick ? "5" : "20" },
  },
  {
    id: "S4",
    packages: [["-p", "echo-app", "--bin", "Echo"]],
    testArgs: ["--ignored", "--nocapture", "--test-threads=1", "performance::remote_apply_benchmark"],
    env: { ECHO_SYNC_PERF_APPLY_BATCHES: "1,8,64", ECHO_SYNC_PERF_WATCH_SAMPLES: quick ? "1" : "3" },
  },
  {
    id: "S5",
    packages: [["-p", "echo-app", "--bin", "Echo"]],
    testArgs: ["--ignored", "--nocapture", "--test-threads=1", "performance::resource_transfer_benchmark"],
    env: {
      ECHO_SYNC_PERF_RESOURCE_MEDIUM_MB: quick ? "8" : "50",
      ECHO_SYNC_PERF_RESOURCE_LARGE_MB: quick ? "32" : "512",
    },
  },
  {
    id: "S6",
    packages: [["-p", "echo-app", "--bin", "Echo"]],
    testArgs: ["--ignored", "--nocapture", "--test-threads=1", "performance::first_snapshot_pagination_benchmark"],
    env: { ECHO_SYNC_PERF_SNAPSHOT_SONGS: quick ? "64" : "300" },
  },
  {
    id: "S7",
    packages: [["-p", "echo-desktop", "--test", "playback_count_performance"]],
    testArgs: ["--ignored", "--nocapture", "--test-threads=1"],
    env: { ECHO_SYNC_PERF_SAMPLES: quick ? "2" : "10", ECHO_SYNC_PERF_PLAYBACK_BATCH: "16" },
  },
];

const active = scenarios.filter((scenario) => include(scenario.id) && !scenario.skip);
const packages = [...new Set(active.flatMap((scenario) => scenario.packages.map((value) => value.join("\u0000"))))].map(
  (value) => value.split("\u0000"),
);

const summary = { ...environment, profiles, scenarios: [] };
for (const profile of profiles) {
  build(profile, packages);
  const profileDir = join(outputRoot, profile);
  mkdirSync(profileDir, { recursive: true });
  for (const scenario of active) {
    const profileArgs = profile === "release" ? ["--release"] : [];
    // `/usr/bin/time` exists on macOS and most Linux boxes; Windows runs the
    // command directly and reports null stats.
    const timePrefix =
      platform() === "darwin"
        ? ["/usr/bin/time", "-l"]
        : existsSync("/usr/bin/time")
          ? ["/usr/bin/time", "-v"]
          : [];
    const command = [
      ...timePrefix,
      "cargo",
      "test",
      ...scenario.packages[0],
      ...profileArgs,
      "--",
      ...scenario.testArgs,
    ];
    const countersBefore = loopbackCounters();
    const result = run(command, scenario.env);
    const countersAfter = loopbackCounters();
    const raw = {
      ...result,
      profile,
      scenario: scenario.id,
      stats: timeStats(result.stderr),
      markers: markers(result.stdout),
      loopback: loopbackDelta(countersBefore, countersAfter),
    };
    writeFileSync(join(profileDir, `${scenario.id}.log`), result.stdout + "\n--- stderr ---\n" + result.stderr);
    writeFileSync(join(profileDir, `${scenario.id}.json`), JSON.stringify(raw, null, 2));
    summary.scenarios.push({
      profile,
      id: scenario.id,
      status: result.status,
      wall_ms: result.wall_ms,
      stats: raw.stats,
      markers: raw.markers,
      loopback: raw.loopback,
    });
    console.log(
      `${profile} ${scenario.id}: exit=${result.status} wall=${(result.wall_ms / 1000).toFixed(1)}s markers=${raw.markers.length}`,
    );
    if (result.status !== 0) {
      console.error(result.stdout);
      console.error(result.stderr);
      throw new Error(`${scenario.id} failed with ${result.status}`);
    }
  }
}
writeFileSync(join(outputRoot, "summary.json"), JSON.stringify(summary, null, 2));
console.log(`\nBaseline artifacts: ${outputRoot}`);
