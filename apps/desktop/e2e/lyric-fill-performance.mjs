import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { arch, cpus, release, totalmem } from "node:os";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const E2E_DIR = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(E2E_DIR, "../../..");
const EVIDENCE = resolve(
  ROOT,
  "openspec/changes/modernize-desktop-ui-and-themes/evidence/lyric-fill-performance.json",
);
const FAILURE_EVIDENCE = resolve(ROOT, "target", "tmp", "lyric-fill-performance.failed.json");
const writeEvidence = process.env.ECHO_LYRIC_PERF_WRITE_EVIDENCE === "1";

function distribution(values) {
  const sorted = [...values].sort((a, b) => a - b);
  const quantile = (q) => sorted[Math.max(0, Math.ceil(sorted.length * q) - 1)] ?? null;
  return {
    count: sorted.length,
    min: sorted[0] ?? null,
    p50: quantile(0.5),
    p95: quantile(0.95),
    p99: quantile(0.99),
    max: sorted.at(-1) ?? null,
    mean: sorted.length ? sorted.reduce((sum, value) => sum + value, 0) / sorted.length : null,
    unit: "ms",
  };
}

function compactMeasurement(measurement) {
  const { firstFillSignature, lastFillSignature, ...rest } = measurement;
  return {
    ...rest,
    publishHandler: distribution(measurement.publishHandlerMs),
    rafFrameDelta: distribution(measurement.frameDeltaMs),
    firstFillSample: firstFillSignature.split("|").slice(0, 8),
    lastFillSample: lastFillSignature.split("|").slice(0, 8),
    longTasks: {
      ...measurement.longTasks,
      count: measurement.longTasks.entries.length,
      totalDurationMs: measurement.longTasks.entries.reduce(
        (sum, entry) => sum + entry.duration,
        0,
      ),
      maxDurationMs: Math.max(0, ...measurement.longTasks.entries.map((entry) => entry.duration)),
    },
  };
}

function assertEvidence(report, cleanup, fail) {
  const assertions = [];
  const expect = (condition, message) => {
    if (!condition) fail(`7.4: ${message}`);
    assertions.push(message);
  };
  const { scenario, currentLineText, react, measurement, initialDom, finalDom, crossLine } = report;
  expect(
    scenario.lineCount === 240 && scenario.durationSeconds === 960,
    "240 timed rows and 960 second duration",
  );
  expect(
    scenario.lastLineStartSeconds + scenario.lineIntervalSeconds === scenario.durationSeconds,
    "duration equals the final line end",
  );
  expect(
    scenario.publishes === 240 && scenario.distinctPositions === 240,
    "240 distinct authoritative same-line positions",
  );
  expect(
    currentLineText.graphemes >= 120 &&
      currentLineText.cjkCodePoints > 0 &&
      currentLineText.latinLetters > 0 &&
      currentLineText.combiningMarks > 0 &&
      currentLineText.multiCodePointGraphemes > 0,
    "long current row contains CJK, Latin, combining and multi-code-point graphemes",
  );
  for (const [label, dom] of [
    ["initial", initialDom],
    ["final", finalDom],
  ]) {
    expect(
      dom.documentRowCount === 240 &&
        dom.expandedRowIndexes.length === 1 &&
        dom.expandedRowIndexes[0] === scenario.measuredLineIndex &&
        dom.currentRowCharacterCount === currentLineText.graphemes,
      `${label} document expands only the current row`,
    );
    expect(
      dom.ordinaryRowCount === 239 &&
        dom.ordinaryRowsWithCharacters === 0 &&
        dom.ordinaryTextMismatches.length === 0 &&
        dom.ordinaryRowsWithMultipleVisualChildren === 0,
      `${label} ordinary rows retain one complete text node and no lyric-char spans`,
    );
  }
  expect(
    react.injected && react.rendererCount > 0,
    "ReactDOM injected into the E2E-only commit probe",
  );
  expect(
    react.probeValidation.enterCommits > 0 && react.probeValidation.exitCommits > 0,
    "known focus UI changes increment root commit counts",
  );
  expect(
    react.ordinaryLyricRowRenders === 0 &&
      react.currentLyricRowRenders === 0 &&
      react.lyricRowRenders === 0,
    "same-line stream has zero performed-work renders for every LyricLine fiber",
  );
  expect(
    react.rootCommits > 0 && react.progressControlDistinctValues >= 239,
    "position-store root commits are attributed to the updating persistent progress control",
  );
  expect(
    measurement.publishHandlerMs.length === 240 &&
      measurement.publishHandlerMs.every((value) => Number.isFinite(value) && value >= 0),
    "all 240 snapshot publish handlers are measured",
  );
  expect(
    measurement.frameDeltaMs.length === 240 &&
      measurement.frameDeltaMs.every((value) => Number.isFinite(value) && value > 0),
    "240 real requestAnimationFrame deltas are measured",
  );
  expect(
    measurement.changedFillPublishes >= 239 &&
      measurement.uniqueFillSignatures >= 239 &&
      measurement.styleWrites > 0,
    "position publishes change real current-row fill writes",
  );
  expect(
    measurement.disallowedStyleWrites.length === 0 && measurement.nonFillStyleDrift.length === 0,
    "current-row visual style writes are limited to --lyric-fill",
  );
  expect(
    measurement.ordinaryRowMutations === 0 && measurement.currentRowDisallowedMutations === 0,
    "ordinary rows have no mutations and current row has no structural/non-fill mutations",
  );
  expect(
    measurement.currentCharacterStyleMutations > 0,
    "MutationObserver confirms actual current-character style mutations",
  );
  expect(
    measurement.transitionRuns.forbidden.length === 0 &&
      measurement.animationStarts.length === 0 &&
      measurement.activeAnimationViolations.length === 0,
    "no position-frame font-size/font-weight/height/spacing/filter/blur transition or animation",
  );
  expect(
    measurement.transitionRuns.allowedFill > 0,
    "registered --lyric-fill transitions remain observable and are classified separately",
  );
  expect(
    measurement.scrollTopWrites.length === 0 &&
      measurement.initialScrollTop === measurement.finalScrollTop,
    "same-line stream performs no automatic scroll and preserves scrollTop",
  );
  expect(
    measurement.maxCurrentGeometryDelta <= 0.01 && measurement.maxViewportGeometryDelta <= 0.01,
    "current-row and lyric viewport geometry remain stable",
  );
  expect(
    crossLine.rootCommits > 0 &&
      crossLine.lyricRowRenders > 0 &&
      crossLine.oldRowCharacterCount === 0 &&
      crossLine.oldRowTextRestored &&
      crossLine.newRowCharacterCount > 0,
    "cross-line commit moves graphemes and restores the old row",
  );
  expect(
    crossLine.transitionRunProperties.includes("font-size") &&
      crossLine.transitionRunProperties.includes("font-weight"),
    "legitimate 240ms cross-line typography transitions are observed outside the position window",
  );
  const reduced = report.reducedMotion;
  expect(
    reduced.mediaMatches &&
      reduced.inlineFill === reduced.expectedFill &&
      reduced.computedFill.endsWith("%") &&
      Number.parseFloat(reduced.computedFill) === Number.parseFloat(reduced.expectedFill),
    "reduced motion preserves immediate authoritative same-line fill",
  );
  expect(
    [reduced.characterTransitionDurations, reduced.rowTransitionDurations]
      .join(",")
      .split(",")
      .every((value) => Number.parseFloat(value) === 0),
    "reduced motion sets lyric character and row transition durations to zero",
  );
  expect(
    Object.values(measurement.cleanup).every(Boolean) &&
      cleanup.restored &&
      cleanup.performanceApiRemoved &&
      cleanup.mediaRestored &&
      !cleanup.devToolsHookPresent,
    "observers, prototypes, React hook and E2E globals are cleaned up",
  );
  return assertions;
}

export async function assertLyricFillPerformance({ cdp, goto, evalJs, waitFor, pass, fail }) {
  let report;
  let cleanup;
  try {
    await cdp.call("Emulation.setDeviceMetricsOverride", {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await goto("lyric-performance");
    report = await evalJs(`window.__echoLyricPerf__.run()`);
    await cdp.call("Emulation.setEmulatedMedia", {
      features: [{ name: "prefers-reduced-motion", value: "reduce" }],
    });
    const reduced = await waitFor(`matchMedia('(prefers-reduced-motion: reduce)').matches`);
    if (!reduced) fail("7.4: Chromium did not apply reduced-motion emulation");
    report.reducedMotion = await evalJs(`window.__echoLyricPerf__.verifyReducedMotion()`);
    await cdp.call("Emulation.setEmulatedMedia", { features: [] });
    const mediaRestored = await waitFor(`!matchMedia('(prefers-reduced-motion: reduce)').matches`);
    cleanup = {
      ...(await evalJs(`window.__echoLyricPerf__.dispose()`)),
      mediaRestored: Boolean(mediaRestored),
    };
  } finally {
    await cdp.call("Emulation.setEmulatedMedia", { features: [] });
    if (!cleanup) {
      try {
        cleanup = await evalJs(`window.__echoLyricPerf__.dispose()`);
      } catch {}
    }
    await cdp.call("Emulation.clearDeviceMetricsOverride");
  }
  let assertions;
  try {
    assertions = assertEvidence(report, cleanup, fail);
  } catch (error) {
    mkdirSync(dirname(FAILURE_EVIDENCE), { recursive: true });
    writeFileSync(
      FAILURE_EVIDENCE,
      `${JSON.stringify({ schemaVersion: 1, generatedAt: new Date().toISOString(), passed: false, failure: error.message, ...report, measurement: compactMeasurement(report.measurement), scenarioCleanup: cleanup }, null, 2)}\n`,
    );
    process.stderr.write(`7.4 diagnostic written to ignored ${FAILURE_EVIDENCE}\n`);
    throw error;
  }
  const browser = await cdp.call("Browser.getVersion");
  const evidence = {
    schemaVersion: 1,
    generatedAt: new Date().toISOString(),
    command: "pnpm --dir apps/desktop test:e2e",
    evidenceWriteRequested: writeEvidence,
    passed: true,
    sourceRevision: execFileSync("git", ["rev-parse", "HEAD"], {
      cwd: ROOT,
      encoding: "utf8",
    }).trim(),
    environment: {
      platform: process.platform,
      osRelease: release(),
      architecture: arch(),
      cpuModel: cpus()[0]?.model ?? "unknown",
      logicalCpuCount: cpus().length,
      totalMemoryBytes: totalmem(),
      node: process.version,
      browser: browser.product,
      headless: true,
      viewport: { width: 1440, height: 900, deviceScaleFactor: 1 },
    },
    ...report,
    measurement: compactMeasurement(report.measurement),
    scenarioCleanup: cleanup,
    assertions,
  };
  if (writeEvidence) {
    mkdirSync(dirname(EVIDENCE), { recursive: true });
    writeFileSync(EVIDENCE, `${JSON.stringify(evidence, null, 2)}\n`);
  }
  pass(
    `7.4: 240 rows/${report.currentLineText.graphemes} graphemes, 240 positions, publish p95 ${evidence.measurement.publishHandler.p95.toFixed(3)}ms, rAF p95 ${evidence.measurement.rafFrameDelta.p95.toFixed(3)}ms`,
  );
  pass(
    `7.4: validated React probe; position-control root commits=${report.react.rootCommits}, ordinary memo row performed-work renders=0`,
  );
  pass(
    `7.4: current-only fill writes, stable geometry/scroll, no forbidden lyric animation; ${writeEvidence ? "tracked evidence updated" : "tracked evidence left unchanged"}`,
  );
}
