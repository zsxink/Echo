#!/usr/bin/env node
// Object-store budget benchmark driver (task 6.2 scenarios plus task 6.3
// sustained workload).
//
// The Rust integration test `object_store_budget` exposes one ignored entry
// point that runs one process per role:
//   - `ECHO_BUDGET_ROLE=server`: a loopback counting stand-in for the object
//     store (memory head/claims, real temporary files for objects/pages).
//   - `ECHO_BUDGET_ROLE=client`: one real Core object-store scenario against
//     that server, writing a JSON report.
//
// This driver builds the test binary, runs the requested scenarios, validates
// every report and counter self-check, runs the two negative injections, and
// writes one aggregate JSON artifact. Any failed assertion exits non-zero.
//
// Helper modules live under `scripts/verify/object-store-budget/`.
//
// Examples:
//   node scripts/verify/object-store-budget.mjs --songs 50000 --idle-minutes 30 --runs 3
//   node scripts/verify/object-store-budget.mjs --songs 1000 --idle-minutes 0 --runs 1
//   node scripts/verify/object-store-budget.mjs --scenario initial --songs 50000 --runs 3
//
// `--scenario sustained` runs the task 6.3 fixed-fixture sustained workload.
// T20 uses a separate, explicit local RustFS instance and real S3 requests.
// node scripts/verify/object-store-budget.mjs --scenario long-lived --commits 10000 --page-kib 32,64,128,256 --runs 3

import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { evaluateAssertions } from "./object-store-budget/assertions.mjs";
import { root } from "./object-store-budget/constants.mjs";
import { environmentInfo } from "./object-store-budget/environment.mjs";
import { runLongLived } from "./object-store-budget/long-lived.mjs";
import { parseOptions } from "./object-store-budget/options.mjs";
import { buildTestBinary } from "./object-store-budget/process.mjs";
import { runIdleGroup, runNegativeCheck, runRepeated } from "./object-store-budget/scenarios.mjs";
import { aggregateScenario, methodology, printSummary } from "./object-store-budget/summary.mjs";

async function main() {
  const options = parseOptions(process.argv.slice(2));
  if (!options.scenarioSelection.has("long-lived") && (options.commits !== null || options.pageKib !== null)) {
    console.warn(
      "--commits/--page-kib apply to the long-lived workload; recorded but not consumed by task 6.2/6.3",
    );
  }
  const stamp = new Date().toISOString().replace(/[:.]/g, "-");
  const runDir = join(root, ".tmp", "object-store-budget", stamp);
  mkdirSync(runDir, { recursive: true });
  mkdirSync(dirname(options.out), { recursive: true });

  if (options.scenarioSelection.has("long-lived")) {
    return runLongLived(options, runDir);
  }
  const commandArgs = process.argv.slice(2);
  const hasSustained = options.scenarioSelection.has("sustained");
  const onlySustained = hasSustained && options.scenarioSelection.size === 1;
  const requirements = new Set(["OS-02", "OS-06", "OS-08", "OS-09", "OS-10"]);
  if (hasSustained) {
    for (const item of ["OS-05", "OS-06", "OS-09"]) requirements.add(item);
  }
  const report = {
    schema: "echo-object-store-budget/v1",
    task: onlySustained ? "6.3" : hasSustained ? "6.2+6.3" : "6.2",
    requirements: [...requirements],
    generated_at: new Date().toISOString(),
    command: `node scripts/verify/object-store-budget.mjs${commandArgs.length > 0 ? ` ${commandArgs.join(" ")}` : ""}`,
    config: {
      songs: options.songs,
      idle_minutes: options.idleMinutes,
      idle_seconds: options.idleSeconds,
      runs: options.runs,
      scenarios: [...options.scenarioSelection],
      audio_bytes: options.audioBytes,
      batch_size: options.batchSize,
      overlap_songs: options.overlapSongs,
      overlap_batch_size: options.overlapBatchSize,
      profile: options.profile,
      commits: options.commits,
      page_kib: options.pageKib,
      negative_checks: options.negativeChecks,
    },
    environment: environmentInfo(options),
    methodology: methodology(options),
    scenarios: {},
    negative_checks: [],
    assertions: [],
    passed: false,
  };

  try {
    const binary = buildTestBinary(options);
    const addScenario = (name, runs) => {
      report.scenarios[name] = {
        runs,
        summary: aggregateScenario(runs),
      };
    };

    if (options.scenarioSelection.has("initial")) {
      const runs = await runRepeated(binary, options, runDir, [
        { name: "initial", scenario: "initial", expectedScenario: "initial" },
      ]);
      addScenario("initial", runs);
    }
    if (options.scenarioSelection.has("overlap")) {
      const runs = await runRepeated(binary, options, runDir, [
        { name: "overlap_forward", scenario: "overlap_forward", expectedScenario: "overlap_forward" },
        { name: "overlap_reverse", scenario: "overlap_reverse", expectedScenario: "overlap_reverse" },
      ]);
      addScenario("overlap_forward", runs.filter((run) => run.scenario === "overlap_forward"));
      addScenario("overlap_reverse", runs.filter((run) => run.scenario === "overlap_reverse"));
    }
    if (options.scenarioSelection.has("contention")) {
      const runs = await runRepeated(binary, options, runDir, [
        { name: "contention", scenario: "contention", expectedScenario: "contention" },
      ]);
      addScenario("contention", runs);
    }
    if (options.scenarioSelection.has("takeover")) {
      const runs = await runRepeated(binary, options, runDir, [
        { name: "takeover", scenario: "takeover", expectedScenario: "takeover" },
      ]);
      addScenario("takeover", runs);
    }
    if (options.scenarioSelection.has("idle")) {
      const runs = await runIdleGroup(binary, options, runDir);
      addScenario("idle_enabled", runs.filter((run) => run.scenario === "idle_enabled"));
      addScenario("idle_disabled", runs.filter((run) => run.scenario === "idle_disabled"));
    }
    if (options.scenarioSelection.has("sustained")) {
      const runs = await runRepeated(binary, options, runDir, [
        { name: "sustained", scenario: "sustained", expectedScenario: "sustained" },
      ]);
      addScenario("sustained", runs);
    }

    if (options.negativeChecks) {
      report.negative_checks.push(
        await runNegativeCheck(
          binary,
          options,
          runDir,
          "over-budget",
          "over-budget",
          "budget violation",
        ),
      );
      report.negative_checks.push(
        await runNegativeCheck(
          binary,
          options,
          runDir,
          "counter-failure",
          "counter-failure",
          "counter self-check failed",
        ),
      );
    }

    report.assertions = evaluateAssertions(report.scenarios, report.negative_checks, options);
    report.passed = report.assertions.every((item) => item.ok);
    report.logs_dir = relative(root, runDir);
    writeFileSync(options.out, `${JSON.stringify(report, null, 2)}\n`);
    printSummary(report);
    console.log(`report: ${relative(process.cwd(), options.out)}`);
    if (!report.passed) process.exitCode = 1;
  } catch (error) {
    report.error = error?.message ?? String(error);
    report.logs_dir = relative(root, runDir);
    report.assertions = [
      ...report.assertions,
      { name: "driver.completed", ok: false, detail: report.error },
    ];
    writeFileSync(options.out, `${JSON.stringify(report, null, 2)}\n`);
    console.error(`object-store budget driver failed: ${report.error}`);
    console.error(`partial report: ${relative(process.cwd(), options.out)}`);
    process.exitCode = 1;
  }
}

await main();
