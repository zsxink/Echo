import { readFileSync } from "node:fs";
import { join } from "node:path";

const LYRIC_EVIDENCE =
  "openspec/changes/modernize-desktop-ui-and-themes/evidence/lyric-fill-performance.json";
const RELEASE_EVIDENCE =
  "openspec/changes/modernize-desktop-ui-and-themes/evidence/release-edit-latency-run.json";
const LYRIC_DRIVER = "apps/desktop/e2e/lyric-fill-performance.mjs";

function readJson(root, path, check) {
  try {
    return JSON.parse(readFileSync(join(root, path), "utf8"));
  } catch (error) {
    check(false, `cannot parse ${path}: ${error.message}`);
    return null;
  }
}

function finiteDistribution(distribution) {
  return (
    distribution &&
    Number.isInteger(distribution.count) &&
    distribution.count > 0 &&
    ["min", "p50", "p95", "p99", "max", "mean"].every(
      (key) => Number.isFinite(distribution[key]) && distribution[key] >= 0,
    ) &&
    distribution.unit === "ms"
  );
}

function checkLyricEvidence(root, document, evidence, check, includes) {
  check(evidence.schemaVersion === 1, "lyric evidence schemaVersion must be 1");
  check(
    evidence.evidenceWriteRequested === true,
    "saved lyric evidence was not generated with the explicit write switch",
  );
  check(
    evidence.passed === true,
    "browser lyric performance evidence did not pass",
  );
  check(
    evidence.command === "pnpm --dir apps/desktop test:e2e",
    "lyric evidence command is not the standard desktop E2E command",
  );
  const {
    scenario,
    currentLineText,
    react,
    measurement,
    crossLine,
    reducedMotion,
  } = evidence;
  check(
    scenario?.lineCount >= 240 &&
      scenario.publishes >= 240 &&
      scenario.distinctPositions === scenario.publishes &&
      scenario.lastLineStartSeconds + scenario.lineIntervalSeconds ===
        scenario.durationSeconds,
    "lyric workload must contain 240+ rows/positions and a consistent final-line duration",
  );
  check(
    currentLineText?.graphemes >= 120 &&
      currentLineText.cjkCodePoints > 0 &&
      currentLineText.latinLetters > 0 &&
      currentLineText.combiningMarks > 0 &&
      currentLineText.multiCodePointGraphemes > 0,
    "lyric evidence lacks the required mixed-grapheme workload",
  );
  for (const phase of ["initialDom", "finalDom"]) {
    const dom = evidence[phase];
    check(
      dom?.documentRowCount === scenario.lineCount &&
        dom.expandedRowIndexes?.length === 1 &&
        dom.expandedRowIndexes[0] === scenario.measuredLineIndex &&
        dom.currentRowCharacterCount === currentLineText.graphemes,
      `${phase} expands more than the current row or loses graphemes`,
    );
    check(
      dom.ordinaryRowCount === scenario.lineCount - 1 &&
        dom.ordinaryRowsWithCharacters === 0 &&
        dom.ordinaryRowsWithMultipleVisualChildren === 0 &&
        dom.ordinaryTextMismatches?.length === 0,
      `${phase} ordinary rows do not retain complete unexpanded text`,
    );
  }
  check(
    react?.injected &&
      react.rendererCount > 0 &&
      react.probeValidation?.enterCommits > 0 &&
      react.probeValidation?.exitCommits > 0,
    "React commit probe is missing or was not validated by known UI commits",
  );
  check(
    react.lyricRowRenders === 0 &&
      react.ordinaryLyricRowRenders === 0 &&
      react.currentLyricRowRenders === 0 &&
      react.derivation?.includes("PerformedWork"),
    "same-line LyricLine performed-work render count is not zero",
  );
  check(
    react.rootCommits === 0 ||
      (react.rootCommitAttribution?.includes("usePlayerPosition") &&
        react.progressControlDistinctValues >= scenario.publishes - 1),
    "non-zero root commits lack a verified position-control attribution",
  );
  check(
    crossLine?.rootCommits > 0 &&
      crossLine.lyricRowRenders > 0 &&
      crossLine.oldRowCharacterCount === 0 &&
      crossLine.oldRowTextRestored &&
      crossLine.newRowCharacterCount > 0,
    "cross-line positive control does not prove React renders and grapheme migration",
  );
  check(
    finiteDistribution(measurement?.publishHandler) &&
      measurement.publishHandler.count === scenario.publishes &&
      finiteDistribution(measurement.rafFrameDelta) &&
      measurement.rafFrameDelta.count === scenario.publishes,
    "publish handler or rAF distribution is incomplete",
  );
  check(
    measurement.changedFillPublishes >= scenario.publishes - 1 &&
      measurement.uniqueFillSignatures >= scenario.publishes - 1 &&
      measurement.styleWrites > 0 &&
      measurement.currentCharacterStyleMutations > 0,
    "position stream did not produce real changing DOM fill writes",
  );
  check(
    measurement.disallowedStyleWrites?.length === 0 &&
      measurement.nonFillStyleDrift?.length === 0 &&
      measurement.ordinaryRowMutations === 0 &&
      measurement.currentRowDisallowedMutations === 0,
    "lyric evidence contains ordinary-row or non-fill DOM mutations",
  );
  check(
    measurement.transitionRuns?.allowedFill > 0 &&
      measurement.transitionRuns.forbidden?.length === 0 &&
      measurement.animationStarts?.length === 0 &&
      measurement.activeAnimationViolations?.length === 0,
    "lyric evidence contains forbidden position-frame animation",
  );
  check(
    measurement.scrollTopWrites?.length === 0 &&
      measurement.initialScrollTop === measurement.finalScrollTop &&
      measurement.maxCurrentGeometryDelta <= 0.01 &&
      measurement.maxViewportGeometryDelta <= 0.01,
    "same-line stream moved lyric geometry or scrollTop",
  );
  check(
    measurement.longTasks?.supported &&
      Number.isFinite(measurement.longTasks.startedAt) &&
      Number.isFinite(measurement.longTasks.endedAt) &&
      measurement.longTasks.endedAt > measurement.longTasks.startedAt &&
      measurement.longTasks.count === measurement.longTasks.entries?.length,
    "long-task observation boundaries or entries are incomplete",
  );
  check(
    reducedMotion?.mediaMatches &&
      reducedMotion.inlineFill === reducedMotion.expectedFill &&
      Number.parseFloat(reducedMotion.computedFill) ===
        Number.parseFloat(reducedMotion.expectedFill),
    "reduced-motion fill did not update immediately",
  );
  check(
    Object.values(measurement.cleanup ?? {}).every(Boolean) &&
      evidence.scenarioCleanup?.restored &&
      evidence.scenarioCleanup.performanceApiRemoved &&
      evidence.scenarioCleanup.mediaRestored &&
      !evidence.scenarioCleanup.devToolsHookPresent,
    "lyric observers, prototypes, media, React hook or E2E globals were not restored",
  );
  includes(document, "7.4 已交付", "delivered browser performance status");
  includes(document, LYRIC_EVIDENCE, "lyric JSON evidence path");
  includes(
    document,
    "openspec/changes/modernize-desktop-ui-and-themes/evidence/lyric-fill-performance.md",
    "lyric Markdown evidence path",
  );
  includes(document, `${scenario.lineCount} 行`, "documented lyric row count");
  includes(
    document,
    `${currentLineText.graphemes} 个 grapheme`,
    "documented grapheme count",
  );
  const publish = measurement.publishHandler;
  const frame = measurement.rafFrameDelta;
  const format = (value) => value.toFixed(3);
  includes(
    document,
    [publish.p50, publish.p95, publish.p99, publish.max].map(format).join("/"),
    "documented publish handler percentiles",
  );
  includes(
    document,
    [frame.p50, frame.p95, frame.p99, frame.max].map(format).join("/"),
    "documented rAF percentiles",
  );
  includes(
    document,
    `rootCommits=${react.rootCommits}`,
    "documented real root commit count",
  );
  includes(
    document,
    `ordinaryLyricRowRenders=${react.ordinaryLyricRowRenders}`,
    "documented ordinary row render count",
  );
}

function checkReleaseEvidence(root, document, run, check, includes) {
  check(
    run.command === "pnpm verify:perf",
    "release performance command drifted",
  );
  check(
    Number.isInteger(run.exitCode),
    "release performance exit code is missing",
  );
  const report = readJson(root, run.reportPath, check);
  check(
    run.reportPassed === report?.passed &&
      run.exitCode === (report?.passed ? 0 : 1),
    "release performance exit code and report status disagree",
  );
  check(
    report?.limit_ms === 50 &&
      report.samples_per_operation === 100 &&
      report.reports?.map((entry) => entry.songs).join(",") === "1000,10000",
    "release performance threshold, samples or library scales drifted",
  );
  for (const entry of report?.reports ?? []) {
    for (const operation of [
      "favorite",
      "create_playlist",
      "add_to_playlist",
      "remove_from_playlist",
    ]) {
      const metric = entry.result?.[operation];
      check(
        metric?.samples === 100 && Number.isFinite(metric.p95_ms),
        `${entry.songs} ${operation} lacks its real p95 result`,
      );
    }
  }
  check(
    run.baseline?.kind === "pre-existing-report" &&
      run.baseline.preMigrationBaselineMeasured === false &&
      run.comparison?.length === 8,
    "release baseline provenance or eight-operation comparison is incomplete",
  );
  for (const row of run.comparison ?? []) {
    check(
      Number.isFinite(row.beforeP95Ms) &&
        Number.isFinite(row.currentP95Ms) &&
        Math.abs(row.currentP95Ms - row.beforeP95Ms - row.deltaMs) < 1e-9,
      `invalid release delta for ${row.songs} ${row.operation}`,
    );
  }
  includes(document, RELEASE_EVIDENCE, "release performance run evidence path");
  includes(
    document,
    `\`pnpm verify:perf\` ${report?.passed ? "通过" : "失败"}（退出码 ${run.exitCode}）`,
    "documented release performance result",
  );
  includes(
    document,
    `passed:${String(report?.passed)}`,
    "documented release report status",
  );
}

function checkEvidenceWriteContract(root, document, check, includes) {
  let driver = "";
  try {
    driver = readFileSync(join(root, LYRIC_DRIVER), "utf8");
  } catch (error) {
    check(false, `cannot read ${LYRIC_DRIVER}: ${error.message}`);
    return;
  }
  check(
    driver.includes('process.env.ECHO_LYRIC_PERF_WRITE_EVIDENCE === "1"'),
    "tracked lyric evidence is not gated by the explicit environment switch",
  );
  const trackedWrites = [...driver.matchAll(/writeFileSync\(\s*EVIDENCE/g)];
  check(
    trackedWrites.length === 1 &&
      /if \(writeEvidence\) \{[\s\S]*?writeFileSync\(\s*EVIDENCE/.test(driver),
    "default E2E path can overwrite tracked lyric evidence",
  );
  check(
    /catch \(error\) \{[\s\S]*?writeFileSync\(\s*FAILURE_EVIDENCE[\s\S]*?throw error;/.test(
      driver,
    ) &&
      driver.includes('"target", "tmp", "lyric-fill-performance.failed.json"'),
    "failed lyric evidence is not isolated to ignored target/tmp output",
  );
  includes(
    document,
    "ECHO_LYRIC_PERF_WRITE_EVIDENCE=1",
    "explicit evidence update command",
  );
  includes(document, "默认运行不会改写", "default read-only evidence contract");
}

export function checkThemePerformanceEvidence(root, document, check, includes) {
  checkEvidenceWriteContract(root, document, check, includes);
  const lyric = readJson(root, LYRIC_EVIDENCE, check);
  if (lyric) checkLyricEvidence(root, document, lyric, check, includes);
  const release = readJson(root, RELEASE_EVIDENCE, check);
  if (release) checkReleaseEvidence(root, document, release, check, includes);
}
