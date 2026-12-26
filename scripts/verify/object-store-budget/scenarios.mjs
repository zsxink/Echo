import { serverBackend } from "./constants.mjs";
import { fail } from "./options.mjs";
import { launchPair, logTail } from "./process.mjs";

function validateReportShape(pair, expectedScenario) {
  const { client, server, clientReport, serverReport, spec } = pair;
  if (client.code !== 0) {
    fail(
      `${spec.label}: client exited with code ${client.code}, signal ${client.signal}` +
        `\n${logTail(client)}`,
    );
  }
  if (server.code !== 0 || pair.serverTimedOut) {
    fail(
      `${spec.label}: server exited with code ${server.code}, signal ${server.signal}, timedOut=${pair.serverTimedOut}` +
        `\n${logTail(server)}`,
    );
  }
  if (clientReport.error) fail(`${spec.label}: ${clientReport.error}`);
  if (serverReport.error) fail(`${spec.label}: ${serverReport.error}`);
  const report = clientReport.value;
  if (report.scenario !== expectedScenario) {
    fail(`${spec.label}: report scenario ${report.scenario} != ${expectedScenario}`);
  }
  if (report.run_index !== spec.runIndex) {
    fail(`${spec.label}: report run_index ${report.run_index} != ${spec.runIndex}`);
  }
  if (report.server_backend !== serverBackend) {
    fail(`${spec.label}: unexpected server_backend: ${report.server_backend}`);
  }
  if (serverReport.value.server_backend !== serverBackend) {
    fail(`${spec.label}: unexpected server report backend: ${serverReport.value.server_backend}`);
  }
  if (!Array.isArray(report.checks) || report.checks.length === 0) {
    fail(`${spec.label}: report has no checks`);
  }
  const failedChecks = report.checks.filter((check) => !check.ok);
  if (failedChecks.length > 0) {
    fail(
      `${spec.label}: ${failedChecks.length} check(s) failed: ` +
        failedChecks
          .slice(0, 8)
          .map((check) => `${check.name} (expected ${check.expected}, actual ${check.actual})`)
          .join("; "),
    );
  }
  if (!report.counter_self_check?.ok) {
    fail(
      `${spec.label}: counter self-check failed: ${(report.counter_self_check?.mismatches ?? []).join("; ")}`,
    );
  }
  if (report.client_stats.total_requests !== report.server_stats.total_requests) {
    fail(
      `${spec.label}: client requests ${report.client_stats.total_requests} != server requests ${report.server_stats.total_requests}`,
    );
  }
  return report;
}

async function runScenario(binary, options, runDir, spec, expectedScenario) {
  const started = Date.now();
  console.log(`[${spec.label}] starting...`);
  const pair = await launchPair(binary, spec, runDir);
  const report = validateReportShape(pair, expectedScenario);
  const wall = Date.now() - started;
  console.log(
    `[${spec.label}] ok (driver ${wall} ms, scenario ${report.wall_ms} ms, ` +
      `client cpu ${report.client_rusage.cpu_s.toFixed(3)}s, ` +
      `server cpu ${report.server_window_rusage.cpu_s.toFixed(3)}s)`,
  );
  return report;
}

export async function runRepeated(binary, options, runDir, specs) {
  const runs = [];
  for (let runIndex = 0; runIndex < options.runs; runIndex += 1) {
    for (const spec of specs) {
      const label = `${spec.name}_run${runIndex + 1}`;
      const report = await runScenario(
        binary,
        options,
        runDir,
        {
          ...spec,
          label,
          runIndex,
          songs: options.songs,
          audioBytes: options.audioBytes,
          batchSize: options.batchSize,
          overlapSongs: options.overlapSongs,
          overlapBatchSize: options.overlapBatchSize,
        },
        spec.expectedScenario,
      );
      runs.push(report);
    }
  }
  return runs;
}

export async function runIdleGroup(binary, options, runDir) {
  const tasks = [];
  for (let runIndex = 0; runIndex < options.runs; runIndex += 1) {
    for (const mode of ["enabled", "disabled"]) {
      const label = `idle_${mode}_run${runIndex + 1}`;
      const spec = {
        name: `idle_${mode}`,
        label,
        runIndex,
        scenario: "idle",
        expectedScenario: `idle_${mode}`,
        idleMode: mode,
        idleSeconds: options.idleSeconds,
        audioBytes: options.audioBytes,
      };
      tasks.push(
        (async () => {
          const started = Date.now();
          console.log(`[${label}] starting (${options.idleSeconds}s idle window)...`);
          const pair = await launchPair(binary, spec, runDir);
          const report = validateReportShape(pair, spec.expectedScenario);
          const wall = Date.now() - started;
          console.log(
            `[${label}] ok (driver ${wall} ms, idle slept ${report.details.idle_slept_seconds}s, ` +
              `client cpu ${report.client_rusage.cpu_s.toFixed(3)}s, ` +
              `server cpu ${report.server_window_rusage.cpu_s.toFixed(3)}s)`,
          );
          return report;
        })(),
      );
    }
  }
  const settled = await Promise.allSettled(tasks);
  const failures = settled
    .filter((item) => item.status === "rejected")
    .map((item) => item.reason?.message ?? String(item.reason));
  if (failures.length > 0) {
    fail(`idle scenarios failed:\n${failures.join("\n")}`);
  }
  return settled.map((item) => item.value);
}

export async function runNegativeCheck(binary, options, runDir, name, inject, marker) {
  const songs = Math.min(options.songs, 8);
  const batchSize = Math.max(1, Math.min(4, songs));
  const audioBytes = Math.max(64, Math.min(options.audioBytes, 128));
  const spec = {
    label: `negative_${name}`,
    scenario: "initial",
    expectedScenario: "initial",
    runIndex: 0,
    songs,
    batchSize,
    audioBytes,
    overlapSongs: songs,
    overlapBatchSize: songs,
    inject,
  };
  console.log(`[${spec.label}] running negative injection ${inject}...`);
  const pair = await launchPair(binary, spec, runDir);
  const combined = `${pair.client.stdout}\n${pair.client.stderr}`;
  const markerFound = combined.includes(marker);
  const failedAsExpected = pair.client.code !== 0 && markerFound;
  const excerpt = combined
    .split("\n")
    .filter((line) => line.includes(marker) || line.includes("object-store budget benchmark failed"))
    .slice(0, 4)
    .join("\n");
  console.log(
    `[${spec.label}] ${failedAsExpected ? "ok" : "FAILED"}: exit ${pair.client.code}, ` +
      `marker ${markerFound ? "found" : "missing"}`,
  );
  return {
    name,
    inject,
    scenario: "initial",
    songs,
    batch_size: batchSize,
    audio_bytes: audioBytes,
    expected: `non-zero exit with "${marker}"`,
    exit_code: pair.client.code,
    signal: pair.client.signal,
    marker,
    marker_found: markerFound,
    passed: failedAsExpected,
    server_exit_code: pair.server.code,
    server_timed_out: pair.serverTimedOut,
    error_excerpt: excerpt,
    logs: pair.logs,
  };
}
