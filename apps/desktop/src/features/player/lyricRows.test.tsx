/**
 * Timed rows receive a bounded visual distance as well as current membership.
 * Render counts use the real memo comparator: same-line renders reach no row,
 * and a line move reaches only rows whose membership or distance bucket changed.
 */

import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { positionTicker, type PositionListener } from "../../player/positionTicker";
import type { LyricFillMode } from "../settings";
import { areLyricLinePropsEqual, type LyricLineProps } from "./lyricLineProps";
import { LyricsColumn } from "./LyricsColumn";
import type { SongLyrics } from "./useLyrics";

let rowRenders = 0;
let renderedRows: number[] = [];

vi.mock("./LyricLine", async () => {
  const { memo } = await import("react");
  const { areLyricLinePropsEqual: comparator } = await import("./lyricLineProps");
  return {
    LyricLine: memo(function CountedLyricLine(props: LyricLineProps) {
      rowRenders += 1;
      renderedRows.push(props.index);
      return (
        <button
          type="button"
          className={props.current ? "lyric-line is-current" : "lyric-line"}
          data-line-idx={props.index}
          data-lyric-distance={props.distance}
          aria-label={props.line.text}
          aria-current={props.current ? "true" : undefined}
        >
          <span className="lyric-text" aria-hidden="true">
            {props.line.text}
          </span>
        </button>
      );
    }, comparator),
  };
});

function makeLyrics(): SongLyrics {
  return {
    source: "embedded",
    timed: true,
    plainText: "",
    lines: Array.from({ length: 24 }, (_, index) => ({
      seconds: index * 10,
      text: `第 ${index + 1} 行`,
    })),
  };
}

const lyrics = makeLyrics();

function column(currentLineIdx: number, fillMode: LyricFillMode = "none") {
  return (
    <LyricsColumn
      lyrics={lyrics}
      focusOpen={false}
      autoScroll={false}
      currentLineIdx={currentLineIdx}
      geometrySettled={true}
      geometrySignature="test-geometry"
      duration={240}
      fillMode={fillMode}
      onResume={() => {}}
      onToggleFocus={() => {}}
    />
  );
}

beforeEach(() => {
  rowRenders = 0;
  renderedRows = [];
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("the lyric rows", () => {
  it("re-renders no row while the current line stays the same", () => {
    const { rerender } = render(column(6));
    const afterMount = rowRenders;
    expect(afterMount).toBe(lyrics.lines.length);

    rerender(column(6));
    expect(rowRenders).toBe(afterMount);
    expect(renderedRows).toHaveLength(afterMount);
  });

  it("does not render any row for frame-rate fill updates", () => {
    let position = 65;
    const listeners = new Set<PositionListener>();
    vi.spyOn(positionTicker, "position").mockImplementation(() => position);
    vi.spyOn(positionTicker, "subscribePosition").mockImplementation((listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    });
    const { container } = render(column(6, "estimatedCharacters"));
    const afterMount = rowRenders;
    expect(container.querySelectorAll(".lyric-char").length).toBeGreaterThan(0);

    act(() => {
      for (const next of [66, 67, 68, 69]) {
        position = next;
        for (const listener of listeners) listener(next);
      }
    });

    expect(rowRenders).toBe(afterMount);
    expect(renderedRows).toHaveLength(afterMount);
    expect(container.querySelectorAll('[data-line-idx="5"] .lyric-char')).toHaveLength(0);
    expect(container.querySelectorAll('[data-line-idx="7"] .lyric-char')).toHaveLength(0);
  });

  it("re-renders only rows whose membership or bounded distance changed", () => {
    const { rerender } = render(column(6));
    const afterMount = rowRenders;
    renderedRows = [];

    rerender(column(7));
    expect(renderedRows).toEqual([3, 4, 5, 6, 7, 8, 9, 10]);
    expect(rowRenders).toBe(afterMount + 8);
  });

  it("publishes symmetric distances and folds every 4+ row into one bucket", () => {
    const { container } = render(column(6));
    const rows = container.querySelectorAll<HTMLElement>(".lyric-line");
    const distances = Array.from(rows, (row) => Number(row.dataset.lyricDistance));

    expect(distances).toEqual(lyrics.lines.map((_, index) => Math.min(Math.abs(index - 6), 4)));
    expect(rows[2]).toHaveAttribute("data-lyric-distance", "4");
    expect(rows[10]).toHaveAttribute("data-lyric-distance", "4");
    expect(new Set(distances)).toEqual(new Set([0, 1, 2, 3, 4]));
  });

  it("uses the farthest bucket for every row when there is no current line", () => {
    const { container } = render(column(-1));
    const rows = container.querySelectorAll(".lyric-line");
    expect(rows).toHaveLength(lyrics.lines.length);
    for (const row of rows) expect(row).toHaveAttribute("data-lyric-distance", "4");
    expect(container.querySelector('[aria-current="true"]')).not.toBeInTheDocument();
  });

  it("marks exactly the current line", () => {
    const { container } = render(column(6));
    const current = container.querySelectorAll('[aria-current="true"]');
    expect(current).toHaveLength(1);
    expect(current[0]).toHaveAttribute("data-line-idx", "6");
    expect(current[0]).toHaveAttribute("data-lyric-distance", "0");
    expect(container.querySelector('[data-line-idx="6"]')).toHaveClass("is-current");
    expect(container.querySelector('[data-line-idx="5"]')).not.toHaveClass("is-current");
  });
});

describe("the lyric row comparator", () => {
  const line = { seconds: 10, text: "第一行" };

  it("treats an unchanged row as equal", () => {
    expect(
      areLyricLinePropsEqual(
        { line, index: 3, current: false, distance: 2 },
        { line, index: 3, current: false, distance: 2 },
      ),
    ).toBe(true);
  });

  it("treats a row whose membership changed as different", () => {
    expect(
      areLyricLinePropsEqual(
        { line, index: 3, current: false, distance: 1 },
        { line, index: 3, current: true, distance: 1 },
      ),
    ).toBe(false);
  });

  it("treats a row whose distance bucket changed as different", () => {
    expect(
      areLyricLinePropsEqual(
        { line, index: 3, current: false, distance: 3 },
        { line, index: 3, current: false, distance: 4 },
      ),
    ).toBe(false);
  });

  it("treats a row whose content changed as different", () => {
    expect(
      areLyricLinePropsEqual(
        { line, index: 3, current: false, distance: 2 },
        { line: { seconds: 10, text: "改过的行" }, index: 3, current: false, distance: 2 },
      ),
    ).toBe(false);
  });
});
