/**
 * The visible song rows must not re-render when the player publishes a
 * snapshot (design §2.5).
 *
 * The rows are counted through a mock that carries exactly the props the
 * real row receives: the count says how many rows a render of the list
 * actually reaches. A position-only publish must reach none of them, and a
 * publish that changes the playing song must reach only the rows whose
 * membership changed.
 */

import { act, render } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { SongView } from "../../ipc/ipc-types.generated";
import { playerStore, usePlayerSnapshot } from "../../player/playerStore";
import type { UiPlayerSnapshot } from "../../player/playerStore";
import { SongList } from "./SongList";
import type { SongRowProps } from "./SongRow";

/** How many song rows have rendered. */
let rowRenders = 0;

vi.mock("./SongRow", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./SongRow")>();
  const { memo } = await import("react");
  const SongRow = actual.SongRow;
  return {
    ...actual,
    SongRow: memo(function CountedSongRow(props: SongRowProps) {
      rowRenders += 1;
      return <SongRow {...props} />;
    }),
  };
});

function makeSongs(): SongView[] {
  return Array.from({ length: 5 }, (_, index) => ({
    id: `song-${index}`,
    title: `歌 ${index}`,
    artist: "Echo",
    durationS: 120,
    favorite: false,
    playCount: 0,
    availability: "available" as const,
    relativePath: `${index}.mp3`,
  }));
}

function snapshot(overrides: Partial<UiPlayerSnapshot> = {}): UiPlayerSnapshot {
  return {
    state: "playing",
    position: 10,
    duration: 120,
    volume: 1,
    muted: false,
    currentQueueEntryId: "entry-1",
    currentSongId: null,
    queueLen: 5,
    mode: "sequential",
    currentTitle: null,
    currentCanImport: false,
    queueRevision: 0,
    ...overrides,
  };
}

const songs = makeSongs();

function noop() {}

/**
 * The list as the library renders it: the playing song comes from the player
 * store, so a publish is what reaches the rows.
 */
function StoreDrivenList() {
  const player = usePlayerSnapshot();
  return (
    <SongList
      songs={songs}
      search=""
      loading={false}
      isLast
      readOnly={false}
      currentSongId={player.currentSongId}
      playing={player.state === "playing"}
      onLoadMore={noop}
      onClearSearch={noop}
      onPlay={noop}
      onFavorite={noop}
      onPlayNext={noop}
      onOpenMenu={noop}
    />
  );
}

beforeEach(() => {
  rowRenders = 0;
  playerStore.publish(snapshot({ currentSongId: "song-1" }));
});

describe("the visible song rows", () => {
  it("do not re-render when a snapshot only advances the position", () => {
    render(<StoreDrivenList />);
    const afterMount = rowRenders;
    expect(afterMount).toBe(songs.length);

    act(() => {
      playerStore.publish(snapshot({ currentSongId: "song-1", position: 20 }));
    });
    // The snapshot's identity survives a position-only publish, so nothing
    // that reads it re-renders — the library grid stays still.
    expect(rowRenders).toBe(afterMount);
  });

  it("re-render only the rows whose playing state changed", () => {
    render(<StoreDrivenList />);
    const afterMount = rowRenders;

    act(() => {
      playerStore.publish(snapshot({ currentSongId: "song-2", position: 20 }));
    });
    // The list re-rendered, but only the row that became the playing one and
    // the one that lost the state changed.
    expect(rowRenders).toBe(afterMount + 2);
  });
});
