import { afterEach, describe, expect, it, vi } from "vitest";

import type { PositionListener } from "../../player/positionTicker";
import { positionTicker } from "../../player/positionTicker";
import {
  calculateLyricLineProgress,
  LyricFillController,
  type ActiveLyricFillMode,
  type LyricPositionSource,
} from "./LyricFillController";
import type { LyricsLine } from "./useLyrics";

class FakePositionSource implements LyricPositionSource {
  current: number | null = 0;
  readonly listeners = new Set<PositionListener>();
  readonly unsubscribes: ReturnType<typeof vi.fn>[] = [];
  readonly position = vi.fn(() => this.current);
  readonly subscribePosition = vi.fn((listener: PositionListener) => {
    this.listeners.add(listener);
    const unsubscribe = vi.fn(() => this.listeners.delete(listener));
    this.unsubscribes.push(unsubscribe);
    return unsubscribe;
  });

  publish(position: number | null): void {
    this.current = position;
    for (const listener of [...this.listeners]) listener(position);
  }
}

const defaultLines = (): LyricsLine[] => [
  { seconds: 0, text: "ABCD" },
  { seconds: 10, text: "Next" },
  { seconds: 20, text: "Last" },
];

function makeTrack(lines: readonly LyricsLine[]): HTMLElement {
  const track = document.createElement("div");
  for (const [index, line] of lines.entries()) {
    const row = document.createElement("button");
    row.dataset.lineIdx = String(index);
    row.setAttribute("aria-label", line.text);
    const visual = document.createElement("span");
    visual.className = "lyric-text";
    visual.setAttribute("aria-hidden", "true");
    visual.textContent = line.text;
    row.appendChild(visual);
    track.appendChild(row);
  }
  return track;
}

function setup(
  mode: ActiveLyricFillMode = "estimatedCharacters",
  lines: LyricsLine[] = defaultLines(),
  duration = 30,
) {
  const track = makeTrack(lines);
  const source = new FakePositionSource();
  const controller = new LyricFillController({ track, lines, duration, mode, ticker: source });
  return { track, source, controller, lines };
}

const row = (track: HTMLElement, index: number) =>
  track.querySelector<HTMLElement>(`[data-line-idx="${index}"]`)!;
const fills = (track: HTMLElement, index: number) =>
  Array.from(row(track, index).querySelectorAll<HTMLElement>(".lyric-char"), (character) =>
    character.style.getPropertyValue("--lyric-fill"),
  );

afterEach(() => {
  positionTicker.preview(null);
  positionTicker.setAnchor({ playing: false, position: null, duration: null, at: 0 });
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("calculateLyricLineProgress", () => {
  const lines = [
    { seconds: 10, text: "first" },
    { seconds: 20, text: "last" },
  ];

  it("clamps the line start, middle and end, then uses track duration for the last line", () => {
    expect(calculateLyricLineProgress(lines, 0, 5, 30)).toBe(0);
    expect(calculateLyricLineProgress(lines, 0, 10, 30)).toBe(0);
    expect(calculateLyricLineProgress(lines, 0, 15, 30)).toBe(0.5);
    expect(calculateLyricLineProgress(lines, 0, 20, 30)).toBe(1);
    expect(calculateLyricLineProgress(lines, 0, 25, 30)).toBe(1);
    expect(calculateLyricLineProgress(lines, 1, 25, 30)).toBe(0.5);
    expect(calculateLyricLineProgress(lines, 1, 30, 30)).toBe(1);
  });

  it.each([0, -1, Number.NaN, Number.POSITIVE_INFINITY])(
    "keeps an unknown or invalid final duration %s unfilled",
    (duration) => {
      expect(calculateLyricLineProgress(lines, 1, 25, duration)).toBe(0);
    },
  );

  it("stays finite and unfilled for invalid positions and non-positive intervals", () => {
    for (const position of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
      expect(calculateLyricLineProgress(lines, 0, position, 30)).toBe(0);
    }
    expect(
      calculateLyricLineProgress(
        [
          { seconds: 0, text: "zero" },
          { seconds: 0, text: "next" },
        ],
        0,
        0,
        30,
      ),
    ).toBe(0);
    expect(
      calculateLyricLineProgress(
        [
          { seconds: 10, text: "negative" },
          { seconds: 9, text: "next" },
        ],
        0,
        10,
        30,
      ),
    ).toBe(0);
    expect(calculateLyricLineProgress([{ seconds: Number.NaN, text: "bad" }], 0, 0, 30)).toBe(0);
  });
});

describe("LyricFillController", () => {
  it("writes whole-line percentages without splitting text and clears the old row at a boundary", () => {
    const { track, source, controller } = setup("line");
    source.current = 0;
    controller.refresh(0);
    expect(row(track, 0).style.getPropertyValue("--lyric-fill")).toBe("0.00%");
    source.publish(5);
    expect(row(track, 0).style.getPropertyValue("--lyric-fill")).toBe("50.00%");
    source.publish(9.999);
    expect(row(track, 0).style.getPropertyValue("--lyric-fill")).toBe("99.99%");
    expect(track.querySelector(".lyric-char")).toBeNull();

    source.publish(10);
    expect(row(track, 0).style.getPropertyValue("--lyric-fill")).toBe("");
    controller.refresh(1);
    expect(row(track, 1).style.getPropertyValue("--lyric-fill")).toBe("0.00%");
    expect(row(track, 0).textContent).toBe("ABCD");
  });

  it("distributes progress across graphemes and expands only the committed current row", () => {
    const { track, source, controller } = setup();
    source.current = 5;
    controller.refresh(0);
    expect(fills(track, 0)).toEqual(["100.00%", "100.00%", "0.00%", "0.00%"]);
    expect(row(track, 1).querySelector(".lyric-char")).toBeNull();
    source.publish(6.25);
    expect(fills(track, 0)).toEqual(["100.00%", "100.00%", "50.00%", "0.00%"]);

    source.publish(12);
    expect(row(track, 0).querySelector(".lyric-char")).toBeNull();
    expect(row(track, 0).textContent).toBe("ABCD");
    expect(track.querySelector(".lyric-char")).toBeNull();
    controller.refresh(1);
    expect(fills(track, 1)).toEqual(["80.00%", "0.00%", "0.00%", "0.00%"]);
    expect(row(track, 0).querySelector(".lyric-char")).toBeNull();
  });

  it("continues one fill sequence through spaces instead of restarting at a visual wrap", () => {
    const text = "ABCD EFGH";
    const lines = [{ seconds: 0, text }];
    const { track, source, controller } = setup("estimatedCharacters", lines, 10);
    source.current = 5;
    controller.refresh(0);
    expect(fills(track, 0)).toEqual([
      "100.00%",
      "100.00%",
      "100.00%",
      "100.00%",
      "50.00%",
      "0.00%",
      "0.00%",
      "0.00%",
      "0.00%",
    ]);
    expect(row(track, 0).textContent).toBe(text);
  });

  it("uses the next timestamp for a non-final row and duration for the final row", () => {
    const lines = [
      { seconds: 0, text: "AAAA" },
      { seconds: 10, text: "BBBB" },
    ];
    const { track, source, controller } = setup("estimatedCharacters", lines, 20);
    source.current = 5;
    controller.refresh(0);
    expect(fills(track, 0)).toEqual(["100.00%", "100.00%", "0.00%", "0.00%"]);
    source.publish(15);
    controller.refresh(1);
    expect(fills(track, 1)).toEqual(["100.00%", "100.00%", "0.00%", "0.00%"]);
  });

  it.each([0, -10, Number.NaN, Number.POSITIVE_INFINITY])(
    "writes only finite zero fills when the final duration is %s",
    (duration) => {
      const lines = [{ seconds: 0, text: "AB" }];
      const { track, source, controller } = setup("estimatedCharacters", lines, duration);
      source.current = 5;
      controller.refresh(0);
      expect(fills(track, 0)).toEqual(["0.00%", "0.00%"]);
      expect(row(track, 0).innerHTML).not.toMatch(/NaN|Infinity/);
      controller.dispose();
    },
  );

  it("does not rewrite an unchanged paused position", () => {
    const { track, source, controller } = setup();
    source.current = 5;
    controller.refresh(0);
    const characters = Array.from(row(track, 0).querySelectorAll<HTMLElement>(".lyric-char"));
    const spies = characters.map((character) => vi.spyOn(character.style, "setProperty"));
    source.publish(5);
    source.publish(5);
    for (const spy of spies) expect(spy).not.toHaveBeenCalled();
    expect(fills(track, 0)).toEqual(["100.00%", "100.00%", "0.00%", "0.00%"]);
  });

  it("restores text, removes CSS and unsubscribes on disposal", () => {
    const { track, source, controller } = setup();
    source.current = 5;
    controller.refresh(0);
    controller.dispose();
    expect(source.unsubscribes[0]).toHaveBeenCalledTimes(1);
    expect(track.querySelector(".lyric-char")).toBeNull();
    expect(row(track, 0).textContent).toBe("ABCD");
    expect(row(track, 0).style.getPropertyValue("--lyric-fill")).toBe("");
    source.publish(7.5);
    controller.refresh(0);
    expect(track.querySelector(".lyric-char")).toBeNull();
  });

  it("keeps real-ticker paused progress with no frame chain and applies a paused seek immediately", () => {
    const frames = new Map<number, FrameRequestCallback>();
    let nextFrame = 0;
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
      nextFrame += 1;
      frames.set(nextFrame, callback);
      return nextFrame;
    });
    vi.stubGlobal("cancelAnimationFrame", (id: number) => frames.delete(id));
    const lines = defaultLines();
    const track = makeTrack(lines);
    positionTicker.setAnchor({ playing: true, position: 5, duration: 30, at: performance.now() });
    const controller = new LyricFillController({
      track,
      lines,
      duration: 30,
      mode: "estimatedCharacters",
    });
    controller.refresh(0);
    expect(frames.size).toBe(1);

    positionTicker.setAnchor({ playing: false, position: 5, duration: 30, at: performance.now() });
    expect(frames.size).toBe(0);
    expect(fills(track, 0)).toEqual(["100.00%", "100.00%", "0.00%", "0.00%"]);
    positionTicker.setAnchor({
      playing: false,
      position: 7.5,
      duration: 30,
      at: performance.now(),
    });
    expect(frames.size).toBe(0);
    expect(fills(track, 0)).toEqual(["100.00%", "100.00%", "100.00%", "0.00%"]);
    controller.dispose();
  });
});
