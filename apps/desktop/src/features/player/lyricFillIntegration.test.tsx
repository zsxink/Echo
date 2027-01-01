import { render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { positionTicker, type PositionListener } from "../../player/positionTicker";
import type { LyricFillMode } from "../settings";
import { LyricsColumn } from "./LyricsColumn";
import type { SongLyrics } from "./useLyrics";

class FakePositionSource {
  current: number | null = 5;
  readonly listeners = new Set<PositionListener>();
  readonly unsubscribes: ReturnType<typeof vi.fn>[] = [];
  readonly position = vi.fn(() => this.current);
  readonly subscribePosition = vi.fn((listener: PositionListener) => {
    this.listeners.add(listener);
    const unsubscribe = vi.fn(() => {
      this.listeners.delete(listener);
    });
    this.unsubscribes.push(unsubscribe);
    return unsubscribe;
  });
}

const timedLyrics = (first = "ABCD"): SongLyrics => ({
  source: "embedded",
  timed: true,
  plainText: "",
  lines: [
    { seconds: 0, text: first },
    { seconds: 10, text: "Next" },
    { seconds: 20, text: "Last" },
  ],
});

function column(
  lyrics: SongLyrics | null,
  fillMode: LyricFillMode,
  currentLineIdx = 0,
  duration = 30,
) {
  return (
    <LyricsColumn
      lyrics={lyrics}
      focusOpen={false}
      autoScroll={false}
      currentLineIdx={currentLineIdx}
      geometrySettled={false}
      geometrySignature="fill-test"
      duration={duration}
      fillMode={fillMode}
    />
  );
}

let source: FakePositionSource;

beforeEach(() => {
  source = new FakePositionSource();
  vi.spyOn(positionTicker, "position").mockImplementation(source.position);
  vi.spyOn(positionTicker, "subscribePosition").mockImplementation(source.subscribePosition);
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("LyricsColumn fill integration", () => {
  it("does not subscribe or split characters in none mode", () => {
    const { container } = render(column(timedLyrics(), "none"));
    expect(source.subscribePosition).not.toHaveBeenCalled();
    expect(container.querySelector(".lyric-char")).toBeNull();
    expect(container.querySelector(".lyric-text")).toHaveAttribute("aria-hidden", "true");
    expect(screen.getByRole("button", { name: "ABCD" })).toHaveAttribute("aria-current", "true");
    expect(container.querySelector(".lyric-line")).not.toHaveAttribute("style");
  });

  it("subscribes for line mode but leaves the visual text unsplit", () => {
    const { container } = render(column(timedLyrics(), "line"));
    expect(source.subscribePosition).toHaveBeenCalledTimes(1);
    expect(container.querySelector(".lyric-char")).toBeNull();
    expect(screen.getByRole("button", { name: "ABCD" })).toHaveAttribute("aria-current", "true");
    expect(screen.getByRole("button", { name: "ABCD" })).toHaveAttribute("aria-label", "ABCD");
    expect(container.querySelector('[data-line-idx="0"]')).toHaveStyle({
      "--lyric-fill": "50.00%",
    });
  });

  it("expands only the current row and keeps whole-row accessible names", () => {
    const { container } = render(column(timedLyrics(), "estimatedCharacters"));
    const current = screen.getByRole("button", { name: "ABCD" });
    expect(current).toHaveAttribute("aria-current", "true");
    expect(current.querySelectorAll(".lyric-char")).toHaveLength(4);
    expect(current.querySelector(".lyric-text")).toHaveAttribute("aria-hidden", "true");
    for (const character of current.querySelectorAll(".lyric-char")) {
      expect(character).toHaveAttribute("aria-hidden", "true");
    }
    expect(container.querySelectorAll('[data-line-idx="1"] .lyric-char')).toHaveLength(0);
    expect(container.querySelectorAll('[data-line-idx="2"] .lyric-char')).toHaveLength(0);
    expect(screen.getByRole("button", { name: "Next" })).toHaveTextContent("Next");
  });

  it("cleans up between estimatedCharacters, line and none without residual fill", () => {
    const lyrics = timedLyrics();
    const { container, rerender } = render(column(lyrics, "estimatedCharacters"));
    expect(container.querySelectorAll(".lyric-char")).toHaveLength(4);

    rerender(column(lyrics, "line"));
    expect(source.unsubscribes[0]).toHaveBeenCalledTimes(1);
    expect(container.querySelector(".lyric-char")).toBeNull();
    expect(screen.getByRole("button", { name: "ABCD" })).toHaveTextContent("ABCD");
    expect(container.querySelector('[data-line-idx="0"]')).toHaveStyle({
      "--lyric-fill": "50.00%",
    });

    rerender(column(lyrics, "none"));
    expect(source.unsubscribes[1]).toHaveBeenCalledTimes(1);
    expect(container.querySelector(".lyric-char")).toBeNull();
    expect(
      container
        .querySelector<HTMLElement>('[data-line-idx="0"]')
        ?.style.getPropertyValue("--lyric-fill"),
    ).toBe("");
    expect(source.subscribePosition).toHaveBeenCalledTimes(2);
  });

  it("starts at the authoritative position when timed lyrics arrive late", () => {
    const { container, rerender } = render(column(null, "estimatedCharacters", -1));
    expect(source.subscribePosition).not.toHaveBeenCalled();
    rerender(column(timedLyrics(), "estimatedCharacters", 0));
    expect(source.subscribePosition).toHaveBeenCalledTimes(1);
    expect(source.position).toHaveBeenCalled();
    expect(
      Array.from(container.querySelectorAll<HTMLElement>(".lyric-char")).map((node) =>
        node.style.getPropertyValue("--lyric-fill"),
      ),
    ).toEqual(["100.00%", "100.00%", "0.00%", "0.00%"]);
  });

  it("disposes old-track state and initializes replacement lyrics at the current position", () => {
    const { container, rerender } = render(column(timedLyrics(), "estimatedCharacters"));
    rerender(column(timedLyrics("WXYZ"), "estimatedCharacters"));
    expect(source.unsubscribes[0]).toHaveBeenCalledTimes(1);
    expect(source.subscribePosition).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole("button", { name: "ABCD" })).toBeNull();
    expect(screen.getByRole("button", { name: "WXYZ" })).toHaveTextContent("WXYZ");
    expect(container.querySelectorAll(".lyric-char")).toHaveLength(4);
  });

  it.each([
    ["plain text", { source: "embedded", timed: false, plainText: "One\nTwo", lines: [] }],
    ["no lyrics", null],
    ["empty lyrics", { source: null, timed: false, plainText: "", lines: [] }],
  ] as const)("does not subscribe for %s", (_label, lyrics) => {
    render(column(lyrics, "estimatedCharacters", -1));
    expect(source.subscribePosition).not.toHaveBeenCalled();
    expect(source.position).not.toHaveBeenCalled();
    expect(document.querySelector(".lyric-char")).toBeNull();
    expect(document.querySelector(".lyrics")).toHaveAttribute("tabindex", "0");
    expect(document.querySelector(".lyrics")).toHaveAccessibleName("歌词；点击歌词行可定位播放");
  });

  it("unsubscribes and removes old fill on unmount", () => {
    const lyrics = timedLyrics();
    const { unmount } = render(column(lyrics, "estimatedCharacters"));
    const current = screen.getByRole("button", { name: "ABCD" });
    unmount();
    expect(source.unsubscribes[0]).toHaveBeenCalledTimes(1);
    expect(source.listeners).toHaveLength(0);
    expect(current.querySelector(".lyric-char")).toBeNull();
    expect(current.style.getPropertyValue("--lyric-fill")).toBe("");
    expect(current.style.cssText).toBe("");
    expect(current.textContent).toBe("ABCD");
  });
});
