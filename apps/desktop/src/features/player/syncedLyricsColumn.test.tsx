/**
 * The lyrics synchronization layer (design §2.2).
 *
 * The column must not receive the per-frame position: the layer between the
 * shared ticker and the column produces the *index* of the current line, and
 * only a new index produces a new render. These cases pin that contract:
 *
 *  - the container's props carry the index, never a position;
 *  - a position that advances inside the same line changes nothing;
 *  - a position that crosses into the next line changes the index.
 */

import { act, render } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { playerStore } from "../../player/playerStore";
import type { UiPlayerSnapshot } from "../../player/playerStore";
import { SyncedLyricsColumn } from "./SyncedLyricsColumn";
import type { SongLyrics } from "./useLyrics";

/** The props the column was rendered with. */
let columnProps: Record<string, unknown> | null = null;
const onCurrentLineBoundary = vi.fn();

vi.mock("./LyricsColumn", () => ({
  LyricsColumn: (props: Record<string, unknown>) => {
    columnProps = props;
    return null;
  },
}));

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

function snapshot(position: number): UiPlayerSnapshot {
  return {
    state: "paused",
    position,
    duration: 240,
    volume: 1,
    muted: false,
    currentQueueEntryId: "entry-1",
    currentSongId: "song-1",
    queueLen: 1,
    mode: "sequential",
    currentTitle: "歌",
    currentCanImport: false,
    queueRevision: 0,
  };
}

const lyrics = makeLyrics();

function column(lyricsIdentity = "e1:s1", lyricsValue = lyrics) {
  return (
    <SyncedLyricsColumn
      lyrics={lyricsValue}
      focusOpen={false}
      autoScroll={false}
      geometrySettled={true}
      geometrySignature="test-geometry"
      duration={240}
      fillMode="estimatedCharacters"
      lyricsIdentity={lyricsIdentity}
      onCurrentLineBoundary={onCurrentLineBoundary}
    />
  );
}

function renderColumn() {
  return render(column());
}

beforeEach(() => {
  columnProps = null;
  onCurrentLineBoundary.mockClear();
});

describe("the lyrics synchronization layer", () => {
  it("hands the column an index, never a position", () => {
    renderColumn();
    act(() => {
      playerStore.publish(snapshot(65));
    });

    expect(columnProps).not.toBeNull();
    expect(columnProps).not.toHaveProperty("currentPosition");
    expect(columnProps?.currentLineIdx).toBe(6);
  });

  it("keeps the same index while the position advances inside the same line", () => {
    renderColumn();
    act(() => {
      playerStore.publish(snapshot(65));
    });
    const first = columnProps?.currentLineIdx;

    onCurrentLineBoundary.mockClear();
    act(() => {
      playerStore.publish(snapshot(68));
    });
    expect(columnProps?.currentLineIdx).toBe(first);
    expect(first).toBe(6);
    expect(onCurrentLineBoundary).not.toHaveBeenCalled();
  });

  it("follows the position into the next line", () => {
    renderColumn();
    act(() => {
      playerStore.publish(snapshot(65));
    });
    expect(columnProps?.currentLineIdx).toBe(6);
    onCurrentLineBoundary.mockClear();

    act(() => {
      playerStore.publish(snapshot(72));
    });
    expect(columnProps?.currentLineIdx).toBe(7);
    expect(onCurrentLineBoundary).toHaveBeenCalledTimes(1);
  });

  it("notifies once for a track or lyrics identity boundary even at the same line index", () => {
    const view = renderColumn();
    act(() => {
      playerStore.publish(snapshot(65));
    });
    expect(columnProps?.currentLineIdx).toBe(6);
    onCurrentLineBoundary.mockClear();

    view.rerender(column());
    expect(onCurrentLineBoundary).not.toHaveBeenCalled();
    view.rerender(column("e2:s2"));
    expect(onCurrentLineBoundary).toHaveBeenCalledTimes(1);
    view.rerender(column("e2:s2", makeLyrics()));
    expect(onCurrentLineBoundary).toHaveBeenCalledTimes(2);
    expect(columnProps?.currentLineIdx).toBe(6);
  });
});
