/**
 * The lyric rows are memoized (design §2.2).
 *
 * A lyric row only knows its line, its index and whether it is the current
 * line. The rows are therefore counted through a mock that carries exactly
 * those props: the count says how many rows a render of the column actually
 * reaches. A position that advances inside the same line must reach none, and
 * a line change must reach exactly the two rows whose membership flipped.
 */

import { render } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { areLyricLinePropsEqual, type LyricLineProps } from "./lyricLineProps";
import { LyricsColumn } from "./LyricsColumn";
import type { SongLyrics } from "./useLyrics";

/** How many lyric rows have rendered. */
let rowRenders = 0;

vi.mock("./LyricLine", async () => {
  const { memo } = await import("react");
  return {
    LyricLine: memo(function CountedLyricLine(props: LyricLineProps) {
      rowRenders += 1;
      return (
        <button
          type="button"
          className={props.current ? "lyric-line is-current" : "lyric-line"}
          data-line-idx={props.index}
          aria-current={props.current ? "true" : undefined}
        >
          {props.line.text}
        </button>
      );
    }),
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

function column(currentLineIdx: number) {
  return (
    <LyricsColumn
      lyrics={lyrics}
      focusOpen={false}
      autoScroll={false}
      currentLineIdx={currentLineIdx}
      geometrySettled={true}
      geometrySignature="test-geometry"
      onResume={() => {}}
      onToggleFocus={() => {}}
    />
  );
}

beforeEach(() => {
  rowRenders = 0;
});

describe("the lyric rows", () => {
  it("re-renders no row while the current line stays the same", () => {
    const { rerender } = render(column(6));
    const afterMount = rowRenders;
    expect(afterMount).toBe(lyrics.lines.length);

    rerender(column(6));
    expect(rowRenders).toBe(afterMount);
  });

  it("re-renders only the two rows whose membership changed", () => {
    const { rerender } = render(column(6));
    const afterMount = rowRenders;

    rerender(column(7));
    expect(rowRenders).toBe(afterMount + 2);
  });

  it("marks exactly the current line", () => {
    const { container } = render(column(6));
    const current = container.querySelectorAll('[aria-current="true"]');
    expect(current).toHaveLength(1);
    expect(current[0]).toHaveAttribute("data-line-idx", "6");
    expect(container.querySelector('[data-line-idx="6"]')).toHaveClass("is-current");
    expect(container.querySelector('[data-line-idx="5"]')).not.toHaveClass("is-current");
  });
});

describe("the lyric row comparator", () => {
  const line = { seconds: 10, text: "第一行" };

  it("treats an unchanged row as equal", () => {
    expect(
      areLyricLinePropsEqual(
        { line, index: 3, current: false },
        { line, index: 3, current: false },
      ),
    ).toBe(true);
  });

  it("treats a row whose membership changed as different", () => {
    expect(
      areLyricLinePropsEqual({ line, index: 3, current: false }, { line, index: 3, current: true }),
    ).toBe(false);
  });

  it("treats a row whose content changed as different", () => {
    expect(
      areLyricLinePropsEqual(
        { line, index: 3, current: false },
        { line: { seconds: 10, text: "改过的行" }, index: 3, current: false },
      ),
    ).toBe(false);
  });
});
