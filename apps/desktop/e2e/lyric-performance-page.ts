import type { MockBridge } from "./mock-bridge";
import {
  createLyricPerformanceLines,
  LYRIC_PERFORMANCE_DURATION_S,
  LYRIC_PERFORMANCE_LINE_COUNT,
  LYRIC_PERFORMANCE_LINE_INTERVAL_S,
  LYRIC_PERFORMANCE_LONG_TEXT,
  LYRIC_PERFORMANCE_MEASURE_INDEX,
  LYRIC_PERFORMANCE_SONG_ID,
} from "./mock-bridge-lyric-performance";
import { LyricMeasurementInstrumentation } from "./lyric-performance-instrumentation";

interface ReactCommitSnapshot {
  injected: boolean;
  rendererCount: number;
  rootCommits: number;
  lyricRowRenders: number;
  ordinaryLyricRowRenders: number;
  currentLyricRowRenders: number;
  lastCommitLyricRowRenders: number;
}

interface ReactProbe {
  snapshot(): ReactCommitSnapshot;
  dispose(): { restored: boolean; rendererCount: number; rootCommits: number };
}

interface LyricPerformanceApi {
  run(): Promise<Record<string, unknown>>;
  verifyReducedMotion(): Promise<Record<string, unknown>>;
  dispose(): Record<string, unknown>;
}

const globals = window as unknown as Record<string, unknown>;
const reactKey = "__echoReactCommitProbe__";
const apiKey = "__echoLyricPerf__";
const expectedLines = createLyricPerformanceLines();
const lineStart = LYRIC_PERFORMANCE_MEASURE_INDEX * LYRIC_PERFORMANCE_LINE_INTERVAL_S;
const graphemes = Array.from(
  new Intl.Segmenter(undefined, { granularity: "grapheme" }).segment(LYRIC_PERFORMANCE_LONG_TEXT),
  (part) => part.segment,
);

const bridge = () => globals.__echoE2E__ as MockBridge;
const react = () => {
  const probe = globals[reactKey] as ReactProbe | undefined;
  if (!probe) throw new Error("React commit probe API is missing");
  return probe;
};
const delay = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const frame = () => new Promise<number>((resolve) => requestAnimationFrame(resolve));

async function waitFor(condition: () => boolean, label: string, timeout = 10_000): Promise<void> {
  const started = performance.now();
  while (!condition()) {
    if (performance.now() - started > timeout) throw new Error(`Timed out: ${label}`);
    await delay(25);
  }
}

function currentRow(): HTMLElement {
  const row = document.querySelector<HTMLElement>(".lyric-line.is-current");
  if (!row) throw new Error("No current lyric row");
  return row;
}

function domSnapshot(): Record<string, unknown> {
  const rows = Array.from(document.querySelectorAll<HTMLElement>(".lyric-line"));
  const ordinary = rows.filter(
    (row) => Number(row.dataset.lineIdx) !== LYRIC_PERFORMANCE_MEASURE_INDEX,
  );
  const allCharacters = Array.from(document.querySelectorAll<HTMLElement>(".lyric-char"));
  return {
    documentRowCount: rows.length,
    expandedRowIndexes: [
      ...new Set(
        allCharacters.map((char) =>
          Number(char.closest<HTMLElement>(".lyric-line")?.dataset.lineIdx),
        ),
      ),
    ],
    currentRowCharacterCount: currentRow().querySelectorAll(".lyric-char").length,
    ordinaryRowCount: ordinary.length,
    ordinaryRowsWithCharacters: ordinary.filter((row) => row.querySelector(".lyric-char")).length,
    ordinaryTextMismatches: ordinary
      .filter(
        (row) =>
          row.querySelector(".lyric-text")?.textContent !==
          expectedLines[Number(row.dataset.lineIdx)]?.text,
      )
      .map((row) => Number(row.dataset.lineIdx)),
    ordinaryRowsWithMultipleVisualChildren: ordinary.filter(
      (row) => row.querySelector(".lyric-text")?.childNodes.length !== 1,
    ).length,
  };
}

function validateReactProbe(): ReactCommitSnapshot {
  const initial = react().snapshot();
  if (!initial.injected) throw new Error("ReactDOM did not inject into the E2E probe");
  return initial;
}

async function validateKnownCommits(): Promise<Record<string, unknown>> {
  const before = react().snapshot().rootCommits;
  document.querySelector<HTMLButtonElement>("#btn-toggle-lyrics-focus")?.click();
  await waitFor(() => document.body.classList.contains("lyrics-focus-open"), "enter focus");
  await delay(400);
  const afterEnter = react().snapshot().rootCommits;
  document.querySelector<HTMLButtonElement>("#btn-toggle-lyrics-focus")?.click();
  await waitFor(() => !document.body.classList.contains("lyrics-focus-open"), "leave focus");
  await delay(800);
  const afterExit = react().snapshot().rootCommits;
  return {
    before,
    afterEnter,
    afterExit,
    enterCommits: afterEnter - before,
    exitCommits: afterExit - afterEnter,
  };
}

async function crossLine(): Promise<Record<string, unknown>> {
  const transitions: string[] = [];
  const onTransition = (event: Event) => {
    const target = event.target;
    if (target instanceof Element && target.closest(".lyrics")) {
      transitions.push((event as TransitionEvent).propertyName);
    }
  };
  document.addEventListener("transitionrun", onTransition, true);
  const before = react().snapshot();
  const nextIndex = LYRIC_PERFORMANCE_MEASURE_INDEX + 1;
  bridge().invoke("seek", {
    position: nextIndex * LYRIC_PERFORMANCE_LINE_INTERVAL_S + 0.5,
  });
  await waitFor(() => Number(currentRow().dataset.lineIdx) === nextIndex, "cross-line current row");
  await delay(500);
  document.removeEventListener("transitionrun", onTransition, true);
  const oldRow = document.querySelector<HTMLElement>(
    `[data-line-idx="${LYRIC_PERFORMANCE_MEASURE_INDEX}"]`,
  );
  const after = react().snapshot();
  return {
    nextIndex,
    rootCommits: after.rootCommits - before.rootCommits,
    lyricRowRenders: after.lyricRowRenders - before.lyricRowRenders,
    ordinaryLyricRowRenders: after.ordinaryLyricRowRenders - before.ordinaryLyricRowRenders,
    currentLyricRowRenders: after.currentLyricRowRenders - before.currentLyricRowRenders,
    oldRowCharacterCount: oldRow?.querySelectorAll(".lyric-char").length ?? -1,
    oldRowTextRestored:
      oldRow?.querySelector(".lyric-text")?.textContent === LYRIC_PERFORMANCE_LONG_TEXT,
    newRowCharacterCount: currentRow().querySelectorAll(".lyric-char").length,
    transitionRunProperties: [...new Set(transitions)],
  };
}

async function run(): Promise<Record<string, unknown>> {
  const probe = validateReactProbe();
  document.querySelector<HTMLButtonElement>('[data-testid="now-playing-trigger"]')?.click();
  await waitFor(() => Boolean(document.querySelector('[data-testid="immersive"]')), "immersive");
  await waitFor(
    () =>
      document.querySelectorAll(".lyric-line").length === LYRIC_PERFORMANCE_LINE_COUNT &&
      Number(currentRow().dataset.lineIdx) === LYRIC_PERFORMANCE_MEASURE_INDEX &&
      currentRow().querySelectorAll(".lyric-char").length === graphemes.length,
    "long lyrics and current graphemes",
  );
  await delay(900);
  const probeValidation = await validateKnownCommits();
  await waitFor(
    () => currentRow().querySelectorAll(".lyric-char").length === graphemes.length,
    "current graphemes after probe validation",
  );
  const initialDom = domSnapshot();
  const lyrics = document.querySelector<HTMLElement>('[data-testid="immersive"] .lyrics');
  if (!lyrics) throw new Error("Lyrics viewport missing");
  const instrumentation = new LyricMeasurementInstrumentation(bridge(), lyrics, currentRow());
  activeInstrumentation = instrumentation;
  const frameDeltaMs: number[] = [];
  const positions: number[] = [];
  const progressValues: string[] = [];
  let reactBefore: ReactCommitSnapshot | undefined;
  let measurementStartedAt = 0;
  let measurementEndedAt = 0;
  try {
    instrumentation.start();
    reactBefore = react().snapshot();
    measurementStartedAt = performance.now();
    let previousFrame = await frame();
    for (let index = 0; index < 240; index += 1) {
      const timestamp = await frame();
      frameDeltaMs.push(timestamp - previousFrame);
      previousFrame = timestamp;
      const position = lineStart + 0.3 + (3.45 * index) / 239;
      positions.push(position);
      bridge().invoke("seek", { position });
      instrumentation.sample();
      progressValues.push(document.querySelector<HTMLInputElement>("#progress")?.value ?? "");
    }
    await frame();
    measurementEndedAt = performance.now();
  } finally {
    if (measurementEndedAt === 0) instrumentation.close();
  }
  const measurement = instrumentation.finish();
  activeInstrumentation = null;
  measurement.positions = positions;
  const reactAfter = react().snapshot();
  if (!reactBefore) throw new Error("React measurement baseline missing");
  const rootCommits = reactAfter.rootCommits - reactBefore.rootCommits;
  const ordinaryLyricRowRenders =
    reactAfter.ordinaryLyricRowRenders - reactBefore.ordinaryLyricRowRenders;
  const currentLyricRowRenders =
    reactAfter.currentLyricRowRenders - reactBefore.currentLyricRowRenders;
  const lyricRowRenders = reactAfter.lyricRowRenders - reactBefore.lyricRowRenders;
  const finalDom = domSnapshot();
  const crossLineResult = await crossLine();
  return {
    scenario: {
      seed: "lyric-performance",
      songId: LYRIC_PERFORMANCE_SONG_ID,
      lineCount: LYRIC_PERFORMANCE_LINE_COUNT,
      lineIntervalSeconds: LYRIC_PERFORMANCE_LINE_INTERVAL_S,
      durationSeconds: LYRIC_PERFORMANCE_DURATION_S,
      lastLineStartSeconds: expectedLines.at(-1)?.seconds,
      measuredLineIndex: LYRIC_PERFORMANCE_MEASURE_INDEX,
      transportState: "paused authoritative seeks",
      publishes: positions.length,
      distinctPositions: new Set(positions).size,
      firstPosition: positions[0],
      lastPosition: positions.at(-1),
    },
    currentLineText: {
      utf16CodeUnits: LYRIC_PERFORMANCE_LONG_TEXT.length,
      codePoints: Array.from(LYRIC_PERFORMANCE_LONG_TEXT).length,
      graphemes: graphemes.length,
      cjkCodePoints: Array.from(LYRIC_PERFORMANCE_LONG_TEXT).filter((char) => /[㐀-鿿]/.test(char))
        .length,
      latinLetters: (LYRIC_PERFORMANCE_LONG_TEXT.match(/[A-Za-z]/g) ?? []).length,
      combiningMarks: (LYRIC_PERFORMANCE_LONG_TEXT.match(/\p{Mark}/gu) ?? []).length,
      multiCodePointGraphemes: graphemes.filter((part) => Array.from(part).length > 1).length,
    },
    react: {
      ...probe,
      probeValidation,
      rootCommits,
      lyricRowRenders,
      ordinaryLyricRowRenders,
      currentLyricRowRenders,
      progressControlDistinctValues: new Set(progressValues).size,
      derivation:
        "Ordinary and current row renders are counted directly from React PerformedWork flags on committed LyricLine fibers, independently of root commit volume.",
      rootCommitAttribution:
        "Full seek snapshots update playerStore.position and publishedAt; usePlaybackProgress consumes usePlayerPosition for the persistent progress control. LyricFillController separately consumes positionTicker without React state.",
    },
    measurement: { ...measurement, frameDeltaMs, measurementStartedAt, measurementEndedAt },
    initialDom,
    finalDom,
    crossLine: crossLineResult,
  };
}

async function verifyReducedMotion(): Promise<Record<string, unknown>> {
  const index = Math.floor(graphemes.length / 2);
  bridge().invoke("seek", { position: lineStart + 0.25 });
  await waitFor(
    () => Number(currentRow().dataset.lineIdx) === LYRIC_PERFORMANCE_MEASURE_INDEX,
    "reduced-motion current row",
  );
  const row = currentRow();
  const targetPosition =
    lineStart + ((index + 0.5) / graphemes.length) * LYRIC_PERFORMANCE_LINE_INTERVAL_S;
  bridge().invoke("seek", { position: targetPosition });
  const character = row.querySelectorAll<HTMLElement>(".lyric-char")[index];
  if (!character) throw new Error("Reduced-motion target grapheme missing");
  const computed = getComputedStyle(character);
  return {
    mediaMatches: matchMedia("(prefers-reduced-motion: reduce)").matches,
    characterIndex: index,
    targetPosition,
    expectedFill: "50.00%",
    inlineFill: character.style.getPropertyValue("--lyric-fill"),
    computedFill: computed.getPropertyValue("--lyric-fill").trim(),
    characterTransitionDurations: computed.transitionDuration,
    rowTransitionDurations: getComputedStyle(row).transitionDuration,
  };
}

let activeInstrumentation: LyricMeasurementInstrumentation | null = null;
const api: LyricPerformanceApi = {
  run,
  verifyReducedMotion,
  dispose: () => {
    activeInstrumentation?.close();
    activeInstrumentation = null;
    const reactCleanup = react().dispose();
    delete globals[apiKey];
    return {
      ...reactCleanup,
      performanceApiRemoved: !(apiKey in globals),
      devToolsHookPresent: "__REACT_DEVTOOLS_GLOBAL_HOOK__" in globals,
    };
  },
};
globals[apiKey] = api;
