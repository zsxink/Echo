/**
 * Tasks 11.3–11.6 — immersive player overlay with lyrics.
 *
 * Acceptance:
 * 11.3: expand shows vinyl + metadata; collapse does not stop playback;
 *        track switching updates in place; no-cover uses a placeholder.
 * 11.4: synced lyrics render with current-line highlight from the
 *        authoritative position; clicking a line sends seek; lyrics
 *        disappear on track change (component remount).
 * 11.5: plain text lyrics render as a static list; "暂无歌词" for no lyrics;
 *        and no source label — the lyrics own the whole block.
 * 11.6: lyrics focus mode is the prototype's `body.lyrics-focus-open` — the
 *        same surface rearranged (cover/meta hidden, lyrics take the whole
 *        area) with the 常驻播放栏 carrying the minimal controls; Escape and
 *        the 收起 button exit focus without closing the player.
 */

import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { playerStore, type UiPlayerSnapshot } from "../../player/playerStore";
import { ImmersivePlayer } from "./ImmersivePlayer";
import { CollectionNavigationProvider } from "../library";
import { AppearanceProvider, resolveAppearance, resolveBuiltInTheme } from "../settings";
import { calculateThemeTokens } from "../../styles/themeTokens";

vi.mock("../../bridge", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../bridge")>();
  const call = vi.fn();
  return {
    ...actual,
    bridge: {
      ...actual.bridge,
      call,
      // Task 6.1 keeps the fire-and-forget path observable: delegate to the
      // same spy so assertions about "which command was sent" still hold.
      fireAndForget: (command: string, ...args: unknown[]) => {
        void call(command, ...args);
      },
    },
    // The real shell composes `cover://<key>`; the test only needs a URL that
    // carries the opaque key.
    assetUrl: (key: string, size = "list") => `cover://${key}?s=${size}`,
  };
});

vi.mock("./useArtworkTint", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./useArtworkTint")>();
  return {
    ...actual,
    useArtworkTint: vi.fn(actual.useArtworkTint),
    // Spied so the exit tests can prove the palette is only dropped when the
    // surface is really gone (issue #85).
    clearArtworkTint: vi.fn(actual.clearArtworkTint),
  };
});

import { bridge } from "../../bridge";
import { clearArtworkTint, useArtworkTint } from "./useArtworkTint";

const call = vi.mocked(bridge.call);

function makeSnapshot(overrides: Partial<UiPlayerSnapshot> = {}): UiPlayerSnapshot {
  return {
    state: "playing",
    position: 30,
    duration: 200,
    volume: 1,
    muted: false,
    currentQueueEntryId: null,
    currentSongId: null,
    queueLen: 0,
    mode: "sequential",
    currentTitle: null,
    currentCanImport: false,
    queueRevision: 0,
    ...overrides,
  };
}

/** Mock song_detail + get_lyrics + song_cover_keys; lyrics defaults to empty. */
function mockService(
  meta: { title?: string; hasCover?: boolean; coverKeys?: Record<string, string> } = {},
  lyrics?: {
    source?: "override" | "embedded" | "sidecar" | null;
    timed?: boolean;
    lines?: { seconds: number; text: string }[];
    plainText?: string;
    parseError?: string | null;
  },
) {
  call.mockReset();
  const lyricsData = {
    source: null as "override" | "embedded" | "sidecar" | null,
    timed: false,
    lines: [] as { seconds: number; text: string }[],
    plainText: "",
    parseError: null as string | null,
    ...lyrics,
  };
  call.mockImplementation((async (cmd: string, ...rest: unknown[]) => {
    if (cmd === "song_detail")
      return {
        songId: (rest[0] as Record<string, unknown>)?.songId,
        title: meta.title ?? "Song",
        hasCover: meta.hasCover ?? true,
      };
    if (cmd === "get_lyrics") return lyricsData;
    // 内置封面 (内置优先): a song without embedded artwork is simply
    // absent from the map.
    if (cmd === "song_cover_keys") return meta.coverKeys ?? {};
    return undefined;
  }) as never);
}

afterEach(() => {
  document.documentElement.removeAttribute("style");
  delete document.documentElement.dataset.echoTheme;
  delete document.documentElement.dataset.colorScheme;
  delete document.documentElement.dataset.artworkKind;
  delete document.documentElement.dataset.immersiveBackgroundStyle;
});

describe("ImmersivePlayer (tasks 11.3–11.6)", () => {
  // The player store is a module-level external store shared by every test, so
  // the overlay/focus flags have to be reset or one test's focus state leaks
  // into the next one's DOM. 歌词专注阅读 also drives `body`, which outlives the
  // component under test, so it is cleared here too.
  beforeEach(() => {
    playerStore.setImmersiveOpen(false);
    playerStore.setFocusOpen(false);
    document.body.classList.remove(
      "player-mode-open",
      "lyrics-focus-open",
      "player-mode-entering",
      "player-mode-closing",
    );
    vi.mocked(clearArtworkTint).mockClear();
  });

  // ---- 11.3 ----

  it("renders nothing when closed", () => {
    playerStore.setImmersiveOpen(false);
    render(<ImmersivePlayer />);
    expect(screen.queryByTestId("immersive")).not.toBeInTheDocument();
  });

  it("shows vinyl view with metadata and fetches song_detail + get_lyrics", async () => {
    mockService({ title: "Lacquer Love" });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    render(<ImmersivePlayer />);
    expect(screen.getByTestId("immersive")).toBeInTheDocument();
    expect(await screen.findByText("Lacquer Love")).toBeInTheDocument();
    const songDetailCalls = call.mock.calls.filter(([cmd]) => cmd === "song_detail");
    const getLyricsCalls = call.mock.calls.filter(([cmd]) => cmd === "get_lyrics");
    expect(songDetailCalls.length).toBe(1);
    expect(getLyricsCalls.length).toBe(1);
  });

  it("no-cover uses a placeholder", async () => {
    mockService({ title: "No Art", hasCover: false });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    const { container } = render(<ImmersivePlayer />);
    expect(container.querySelector(".vinyl-nocover")).not.toBeNull();
    expect(await screen.findByText("No Art")).toBeInTheDocument();
  });

  it("puts the embedded artwork on the record label (内置优先)", async () => {
    mockService({ title: "Art Song", hasCover: true, coverKeys: { s1: "cv1-abc" } });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    const { container } = render(<ImmersivePlayer />);
    const img = await waitFor(() => {
      const found = container.querySelector<HTMLImageElement>(".ring-art");
      if (!found) throw new Error("artwork not rendered yet");
      return found;
    });
    expect(img.getAttribute("src")).toBe("cover://cv1-abc?s=detail");
    // The palette probe consumes the same URL the <img> renders — the
    // origin-clean pixel read must stay on the original, never a thumbnail.
    expect(vi.mocked(useArtworkTint)).toHaveBeenCalledWith(
      "cv1-abc",
      "cover://cv1-abc?s=detail",
      true,
    );
    // A resolved artwork means the drawn label placeholder is not in play.
    expect(container.querySelector(".vinyl-nocover")).toBeNull();
  });

  it("collapsing does not stop playback", async () => {
    mockService();
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    const { unmount } = render(<ImmersivePlayer />);
    await screen.findByTestId("immersive");
    fireEvent.click(screen.getByLabelText("收起播放器"));
    unmount();
    expect(
      call.mock.calls.some(([cmd]) => cmd === "player_control" || cmd === "queue_command"),
    ).toBe(false);
  });

  it("updates in place on track change", async () => {
    call.mockReset();
    call.mockImplementation((async (cmd: string, ...rest: unknown[]) => {
      const songId = (rest[0] as Record<string, unknown>)?.songId;
      if (cmd === "song_detail")
        return { songId, title: songId === "s1" ? "One" : "Two", hasCover: true };
      if (cmd === "get_lyrics")
        return { source: null, timed: false, lines: [], plainText: "", parseError: null };
      return undefined;
    }) as never);

    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    const { rerender } = render(<ImmersivePlayer />);
    expect(await screen.findByText("One")).toBeInTheDocument();
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e2",
        currentSongId: "s2",
        queueRevision: 0,
      }),
    );
    rerender(<ImmersivePlayer />);
    expect(await screen.findByText("Two")).toBeInTheDocument();
  });

  // ---- 11.4: synced lyrics ----

  it("renders synced lyrics with the current line from the authoritative position", async () => {
    mockService(
      {},
      {
        source: "embedded",
        timed: true,
        lines: [
          { seconds: 0, text: "A" },
          { seconds: 5, text: "B" },
          { seconds: 10, text: "C" },
        ],
      },
    );
    playerStore.setImmersiveOpen(true);
    // position=7 → B is current (5 <= 7 < 10).
    playerStore.publish(
      makeSnapshot({
        position: 7,
        duration: 30,
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    render(<ImmersivePlayer />);
    const list = await screen.findByTestId("lyrics-list");
    const lines = list.querySelectorAll(".lyric-line");
    expect(lines).toHaveLength(3);
    expect(lines[1]).toHaveClass("is-current");
    expect(lines[1]).toHaveAttribute("aria-current", "true");
    expect(lines[2]).not.toHaveClass("is-current");
  });

  it("clicking a synced line sends seek to that line's timestamp", async () => {
    mockService(
      {},
      {
        source: "sidecar",
        timed: true,
        lines: [
          { seconds: 0, text: "First" },
          { seconds: 12, text: "Second" },
        ],
      },
    );
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    render(<ImmersivePlayer />);
    const list = await screen.findByTestId("lyrics-list");
    const before = call.mock.calls.filter(([c]) => c === "seek").length;
    fireEvent.click(list.querySelectorAll(".lyric-line")[1]);
    const seekCalls = call.mock.calls.filter(([c]) => c === "seek");
    expect(seekCalls.length).toBe(before + 1);
    expect(seekCalls[seekCalls.length - 1][1]).toEqual({ position: 12 });
  });

  it("carries no header row above the lyrics", async () => {
    mockService({}, { source: "sidecar", timed: true, lines: [{ seconds: 0, text: "Hi" }] });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    render(<ImmersivePlayer />);
    await screen.findByTestId("lyrics-list");

    // The lyrics own the whole block. No source label (the product dropped it),
    // no reading-toggle button either — the entry is the lyrics area itself —
    // and 回到当前行 exists only while auto-follow is paused, so a freshly
    // opened surface shows no row above the column at all.
    expect(document.querySelector(".lyrics-label")).toBeNull();
    expect(document.querySelector(".lyrics-actions")).toBeNull();
    expect(screen.queryByText(/歌词来源/)).toBeNull();
    expect(screen.queryByText("歌词专注阅读")).toBeNull();
    expect(screen.queryByText("回到当前行")).toBeNull();
  });

  // ---- 11.5: plain text / no lyrics ----

  it("renders plain text lyrics as a static list", async () => {
    mockService(
      {},
      {
        source: "embedded",
        timed: false,
        plainText: "Line one\nLine two",
      },
    );
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    render(<ImmersivePlayer />);
    const plainList = await screen.findByTestId("lyrics-plain-list");
    const plainLines = plainList.querySelectorAll(".lyrics-line-plain");
    expect(plainLines).toHaveLength(2);
    expect(plainLines[0].textContent).toBe("Line one");
  });

  it("shows the no-lyrics empty state and clears it on track change", async () => {
    mockService();
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    const { rerender } = render(<ImmersivePlayer />);
    expect(await screen.findByTestId("lyrics-empty")).toBeInTheDocument();
    expect(screen.getByText("暂无歌词")).toBeInTheDocument();

    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e2",
        currentSongId: "s2",
        queueRevision: 0,
      }),
    );
    rerender(<ImmersivePlayer />);
    expect(await screen.findByTestId("lyrics-empty")).toBeInTheDocument();
  });

  // ---- 11.6: lyrics focus mode ----

  it("enters focus by rearranging the same surface, not by stacking a second one", async () => {
    mockService(
      {},
      { source: "embedded", timed: true, lines: [{ seconds: 0, text: "Focus line" }] },
    );
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    render(<ImmersivePlayer />);
    // The entry is the lyrics area itself (the prototype's `lyricsCard`): the
    // 歌词专注阅读 button is gone, activating the block is the whole gesture.
    const block = await screen.findByTestId("lyrics");
    expect(screen.queryByText("歌词专注阅读")).toBeNull();
    fireEvent.click(block);

    // 歌词专注阅读 is the prototype's `body.lyrics-focus-open`: the immersive
    // surface rearranged in place. There is no second surface to find — the
    // body switch and the lyrics block's state carry it.
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(true);
    expect(block).toHaveClass("is-focus");
    // The lyrics still render (so focus is never a blank screen), and the block
    // now announces the way back out.
    expect(await screen.findByText("Focus line")).toBeInTheDocument();
    expect(block).toHaveAccessibleName("退出歌词专注阅读");
  });

  it("enters focus from the keyboard too, without a button of its own", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "K" }] });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    render(<ImmersivePlayer />);
    const block = await screen.findByTestId("lyrics");
    expect(block).toHaveAttribute("tabindex", "0");
    expect(block).toHaveAccessibleName("展开歌词专注阅读");

    // Enter and Space are the prototype's own activation keys (1793).
    fireEvent.keyDown(block, { key: "Enter" });
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(true);
    fireEvent.keyDown(block, { key: " " });
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(false);

    // A lyric line keeps its own Enter (seek), it must not also flip reading.
    fireEvent.keyDown(screen.getByText("K"), { key: "Enter" });
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(false);
  });

  it("does not repeat the player bar's transport inside the surface", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "X" }] });
    playerStore.setImmersiveOpen(true);
    playerStore.setFocusOpen(true);
    playerStore.publish(
      makeSnapshot({
        state: "paused",
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    render(<ImmersivePlayer />);
    await screen.findAllByText("X");

    // The 常驻播放栏 below carries every transport control, in focus mode and
    // out of it; a set inside the surface would duplicate each button and eat
    // the lyrics column. This harness renders only the surface, so the surface
    // must expose none of them.
    const surface = screen.getByTestId("immersive");
    expect(surface.querySelector(".controls")).toBeNull();
    for (const name of ["播放", "暂停", "上一首", "下一首", "列表循环"]) {
      expect(screen.queryByLabelText(name)).toBeNull();
    }
    expect(document.querySelector(".lyrics-focus-controls")).toBeNull();
  });

  it("Escape exits focus without closing the immersive player", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "X" }] });
    playerStore.setImmersiveOpen(true);
    playerStore.setFocusOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    render(<ImmersivePlayer />);
    await screen.findByTestId("lyrics");
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(true);

    fireEvent.keyDown(window, { key: "Escape" });
    // Focus unwinds first (the spec's Escape order) and the immersive surface
    // itself stays open behind it.
    await waitFor(() => expect(document.body.classList.contains("lyrics-focus-open")).toBe(false));
    expect(playerStore.getUi().focusOpen).toBe(false);
    expect(screen.getByTestId("immersive")).toBeInTheDocument();
  });

  it("leaves focus via the 收起 button without closing the immersive player", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "X" }] });
    playerStore.setImmersiveOpen(true);
    playerStore.setFocusOpen(true);
    playerStore.publish(
      makeSnapshot({
        state: "paused",
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    render(<ImmersivePlayer />);
    await screen.findAllByText("X");

    // The prototype's `setLyricsFocus`/`modeDismiss` pair rewrites this
    // button's label and makes it the way out of 歌词专注阅读.
    const exit = screen.getByTestId("close-player-mode");
    expect(exit).toHaveAccessibleName("退出歌词专注阅读");

    fireEvent.click(exit);
    await waitFor(() => expect(document.body.classList.contains("lyrics-focus-open")).toBe(false));
    expect(screen.getByTestId("immersive")).toBeInTheDocument();
    // …and it reverts to closing the player rather than the focus state.
    expect(screen.getByTestId("close-player-mode")).toHaveAccessibleName("收起播放器");
  });

  it("toggles focus by clicking the lyrics block, and leaves lyric lines to seek", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "Line A" }] });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    render(<ImmersivePlayer />);
    const block = await screen.findByTestId("lyrics");

    // The prototype makes the whole lyrics block the toggle (`lyricsCard`).
    fireEvent.click(block);
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(true);
    fireEvent.click(block);
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(false);

    // A lyric line is a seek target, not a toggle: clicking it must not flip
    // the reading state as a side effect.
    fireEvent.click(screen.getByText("Line A"));
    expect(call).toHaveBeenCalledWith("seek", { position: 0 });
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(false);
  });

  it("offers focus for plain-text lyrics too, not only synced ones", async () => {
    mockService({}, { source: "embedded", timed: false, plainText: "plain line" });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    render(<ImmersivePlayer />);

    // The entry is not gated on `timed` any more: spec only requires entering
    // from the lyrics area, and the whole 歌词专注阅读 button is gone.
    const block = await screen.findByTestId("lyrics");
    fireEvent.click(block);
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(true);
    expect(screen.getByText("plain line")).toBeInTheDocument();
  });

  it("restores auto-scroll via 回到当前行 after manual scroll pauses it", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "A" }] });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueRevision: 0,
      }),
    );
    render(<ImmersivePlayer />);
    await screen.findByTestId("lyrics-list");
    // Manual scroll pauses auto-scroll and reveals the "回到当前行" action. The
    // listener sits on the immersive surface (capture phase) because which
    // element scrolls depends on the layout — and it listens to the *input*
    // (wheel), not to the scroll event, because auto-follow scrolls the column
    // itself and the two cannot be told apart downstream.
    fireEvent.wheel(screen.getByTestId("lyrics"));
    const back = await screen.findByText("回到当前行");
    fireEvent.click(back);
    // After clicking back, the action is no longer offered (auto-scroll resumed).
    expect(screen.queryByText("回到当前行")).not.toBeInTheDocument();
    // …and the floating action must not double as the block's reading toggle:
    // the block toggles on activation, so the click has to stop at the button.
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(false);
  });
});

/**
 * Issue #118 — 歌手 / 专辑 in the immersive surface navigate like the list rows.
 *
 * The overlay covers the workspace, so a link has to leave the surface (and
 * 歌词专注阅读, which is a state of it) before the shell switches views.
 */
describe("ImmersivePlayer artist/album links (issue #118)", () => {
  function mockDetail(detail: Record<string, unknown>) {
    call.mockReset();
    call.mockImplementation((async (cmd: string) => {
      if (cmd === "song_detail") return detail;
      if (cmd === "get_lyrics") return { source: null, timed: false, lines: [], plainText: "" };
      if (cmd === "song_cover_keys") return {};
      return undefined;
    }) as never);
  }

  function renderInProvider() {
    const openArtist = vi.fn();
    const openAlbum = vi.fn();
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({ currentQueueEntryId: "e1", currentSongId: "s1", queueRevision: 0 }),
    );
    render(
      <CollectionNavigationProvider openArtist={openArtist} openAlbum={openAlbum}>
        <ImmersivePlayer />
      </CollectionNavigationProvider>,
    );
    return { openArtist, openAlbum };
  }

  it("closes the immersive surface before navigating to the artist", async () => {
    mockDetail({
      songId: "s1",
      title: "心房",
      artist: "陈婧霏",
      album: "猩红",
      artistKey: "陈婧霏",
      albumKey: "猩红",
      durationS: 200,
      hasCover: false,
    });
    const { openArtist, openAlbum } = renderInProvider();
    playerStore.setFocusOpen(true);

    fireEvent.click(await screen.findByRole("button", { name: "打开歌手 陈婧霏" }));

    expect(openArtist).toHaveBeenCalledWith("陈婧霏");
    expect(openAlbum).not.toHaveBeenCalled();
    // The surface and its focus layout are gone before the new view appears.
    expect(playerStore.getUi().immersiveOpen).toBe(false);
    expect(playerStore.getUi().focusOpen).toBe(false);
    // The surface stays for the 180ms exit and then unmounts (issue #85).
    await waitFor(() => expect(screen.queryByTestId("immersive")).not.toBeInTheDocument());
  });

  it("closes the immersive surface before navigating to the album", async () => {
    mockDetail({
      songId: "s1",
      title: "心房",
      artist: "陈婧霏",
      album: "猩红",
      artistKey: "陈婧霏",
      albumKey: "猩红",
      durationS: 200,
      hasCover: false,
    });
    const { openAlbum } = renderInProvider();

    fireEvent.click(await screen.findByRole("button", { name: "打开专辑 猩红" }));

    expect(openAlbum).toHaveBeenCalledWith("猩红");
    expect(playerStore.getUi().immersiveOpen).toBe(false);
    await waitFor(() => expect(screen.queryByTestId("immersive")).not.toBeInTheDocument());
  });

  it("leaves playback and the queue untouched", async () => {
    mockDetail({
      songId: "s1",
      title: "心房",
      artist: "陈婧霏",
      album: "猩红",
      artistKey: "陈婧霏",
      albumKey: "猩红",
      durationS: 200,
      hasCover: false,
    });
    const { openArtist } = renderInProvider();
    await screen.findByRole("button", { name: "打开歌手 陈婧霏" });
    const before = playerStore.getSnapshot();
    call.mockClear();

    fireEvent.click(screen.getByRole("button", { name: "打开歌手 陈婧霏" }));

    expect(openArtist).toHaveBeenCalledTimes(1);
    expect(playerStore.getSnapshot()).toEqual(before);
    expect(call).not.toHaveBeenCalledWith("player_control", expect.anything());
  });

  it("keeps missing metadata as plain text", async () => {
    mockDetail({ songId: "s1", title: "心房", artist: null, album: null, hasCover: false });
    renderInProvider();

    expect(await screen.findByText(/未知艺人/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /打开歌手/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /打开专辑/ })).toBeNull();
  });

  it("keeps a temporary item's metadata as plain text", async () => {
    call.mockReset();
    call.mockImplementation((async (cmd: string) => {
      if (cmd === "get_lyrics") return { source: null, timed: false, lines: [], plainText: "" };
      if (cmd === "song_cover_keys") return {};
      return null;
    }) as never);
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        currentQueueEntryId: "temp-1",
        currentSongId: null,
        currentTitle: "晴天.mp3",
        currentArtist: "未知歌手",
        currentAlbum: null,
        currentCanImport: true,
      }),
    );
    render(
      <CollectionNavigationProvider openArtist={vi.fn()} openAlbum={vi.fn()}>
        <ImmersivePlayer />
      </CollectionNavigationProvider>,
    );

    expect(await screen.findByText(/未知歌手/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /打开歌手/ })).toBeNull();
  });
});

/**
 * Issue #85 — the immersive surface is a four-phase state machine, not a
 * boolean mount. These cover the lifecycle the browser e2e cannot see in jsdom:
 * delayed unmount, inert/aria-hidden during exit, focus restore, palette
 * lifetime, frozen focus layout, and track changes that never remount.
 */
describe("ImmersivePlayer transitions (issue #85)", () => {
  function Opener() {
    return (
      <button
        type="button"
        data-testid="open-immersive"
        onClick={() => playerStore.setImmersiveOpen(true)}
      >
        展开播放器
      </button>
    );
  }

  function publishSong(songId = "s1", entry = "e1") {
    playerStore.publish(
      makeSnapshot({ currentQueueEntryId: entry, currentSongId: songId, queueRevision: 0 }),
    );
  }

  it("mounts in opening, settles to open, and exposes data-phase", async () => {
    mockService();
    const { container } = render(
      <>
        <Opener />
        <ImmersivePlayer />
      </>,
    );
    fireEvent.click(screen.getByTestId("open-immersive"));
    const surface = await screen.findByTestId("immersive");
    expect(surface).toHaveAttribute("data-phase", "opening");
    expect(document.body.classList.contains("player-mode-entering")).toBe(true);

    await waitFor(() => expect(surface).toHaveAttribute("data-phase", "open"));
    expect(document.body.classList.contains("player-mode-entering")).toBe(false);
    expect(document.body.classList.contains("player-mode-open")).toBe(true);
    expect(container.querySelector(".now-playing-popover")).not.toBeNull();
  });

  it("keeps the surface mounted during the exit, then unmounts and restores focus", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "X" }] });
    publishSong();
    render(
      <>
        <Opener />
        <ImmersivePlayer />
      </>,
    );
    const opener = screen.getByTestId("open-immersive");
    opener.focus();
    fireEvent.click(opener);
    const surface = await screen.findByTestId("immersive");
    await waitFor(() => expect(surface).toHaveAttribute("data-phase", "open"));
    fireEvent.keyDown(window, { key: "Escape" });

    expect(surface).toHaveAttribute("data-phase", "closing");
    expect(surface).toHaveAttribute("aria-hidden", "true");
    expect(surface).toHaveAttribute("inert");
    expect(document.body.classList.contains("player-mode-open")).toBe(true);
    expect(document.body.classList.contains("player-mode-closing")).toBe(true);
    expect(document.activeElement).toBe(opener);

    // Escape no longer targets the layer that already left the stack: the
    // pending close must not be reset or double-fired.
    fireEvent.keyDown(window, { key: "Escape" });
    expect(surface).toHaveAttribute("data-phase", "closing");

    await waitFor(() => expect(screen.queryByTestId("immersive")).not.toBeInTheDocument());
    expect(document.body.classList.contains("player-mode-open")).toBe(false);
    expect(document.body.classList.contains("player-mode-closing")).toBe(false);
  });

  it("keeps the artwork palette until the exit has finished", async () => {
    mockService();
    publishSong();
    act(() => playerStore.setImmersiveOpen(true));
    render(<ImmersivePlayer />);
    await screen.findByTestId("immersive");
    vi.mocked(clearArtworkTint).mockClear();

    act(() => playerStore.setImmersiveOpen(false));
    expect(screen.getByTestId("immersive")).toHaveAttribute("data-phase", "closing");
    expect(clearArtworkTint).not.toHaveBeenCalled();

    await waitFor(() => expect(screen.queryByTestId("immersive")).not.toBeInTheDocument());
    expect(clearArtworkTint).toHaveBeenCalled();
  });

  it("freezes 歌词专注阅读 until the exiting surface is gone", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "X" }] });
    publishSong();
    act(() => playerStore.setImmersiveOpen(true));
    render(<ImmersivePlayer />);
    await screen.findByTestId("immersive");
    await waitFor(() =>
      expect(screen.getByTestId("immersive")).toHaveAttribute("data-phase", "open"),
    );
    act(() => playerStore.setFocusOpen(true));
    await waitFor(() => expect(document.body.classList.contains("lyrics-focus-open")).toBe(true));

    // Closing clears `focusOpen` in the store, but the collapse must animate
    // out of the focused arrangement rather than restore the cover first.
    act(() => playerStore.setImmersiveOpen(false));
    const surface = screen.getByTestId("immersive");
    expect(surface).toHaveAttribute("data-phase", "closing");
    expect(surface).toHaveAttribute("data-focus", "true");
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(true);

    await waitFor(() => expect(screen.queryByTestId("immersive")).not.toBeInTheDocument());
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(false);
  });

  it("converges to one closed when a track changes during the exit", async () => {
    call.mockReset();
    call.mockImplementation((async (cmd: string, ...rest: unknown[]) => {
      if (cmd === "song_detail") {
        const songId = (rest[0] as Record<string, unknown>)?.songId;
        return { songId, title: songId === "s1" ? "One" : "Two", hasCover: true };
      }
      if (cmd === "get_lyrics")
        return { source: null, timed: false, lines: [], plainText: "", parseError: null };
      if (cmd === "song_cover_keys") return {};
      return undefined;
    }) as never);

    publishSong("s1", "e1");
    act(() => playerStore.setImmersiveOpen(true));
    render(<ImmersivePlayer />);
    const surface = await screen.findByTestId("immersive");
    await waitFor(() => expect(surface).toHaveAttribute("data-phase", "open"));

    act(() => playerStore.setImmersiveOpen(false));
    expect(surface).toHaveAttribute("data-phase", "closing");

    // The queued track change is data only: no remount, no second entry, and
    // the exit continues to its single `closed`.
    playerStore.publish(
      makeSnapshot({ currentQueueEntryId: "e2", currentSongId: "s2", queueRevision: 0 }),
    );
    expect(screen.getByTestId("immersive")).toBe(surface);
    expect(surface).toHaveAttribute("data-phase", "closing");
    expect(await screen.findByText("Two")).toBeInTheDocument();
    expect(surface).toHaveAttribute("data-phase", "closing");

    await waitFor(() => expect(screen.queryByTestId("immersive")).not.toBeInTheDocument());
    expect(document.body.classList.contains("player-mode-open")).toBe(false);
    expect(document.body.classList.contains("player-mode-closing")).toBe(false);
  });

  it("updates the cover in place on a track change without replaying the entry", async () => {
    call.mockReset();
    call.mockImplementation((async (cmd: string, ...rest: unknown[]) => {
      if (cmd === "song_detail") {
        const songId = (rest[0] as Record<string, unknown>)?.songId;
        return { songId, title: songId === "s1" ? "One" : "Two", hasCover: true };
      }
      if (cmd === "get_lyrics")
        return { source: null, timed: false, lines: [], plainText: "", parseError: null };
      if (cmd === "song_cover_keys") return { s1: "cv1", s2: "cv2" };
      return undefined;
    }) as never);

    publishSong("s1", "e1");
    act(() => playerStore.setImmersiveOpen(true));
    render(<ImmersivePlayer />);
    const surface = await screen.findByTestId("immersive");
    await waitFor(() => expect(surface).toHaveAttribute("data-phase", "open"));
    await waitFor(() =>
      expect(surface.querySelector('.ring-art[src="cover://cv1?s=detail"]')).not.toBeNull(),
    );
    call.mockClear();

    playerStore.publish(
      makeSnapshot({ currentQueueEntryId: "e2", currentSongId: "s2", queueRevision: 0 }),
    );

    // No remount: the node, its phase and the surface identity survive.
    expect(screen.getByTestId("immersive")).toBe(surface);
    expect(surface).toHaveAttribute("data-phase", "open");
    expect(await screen.findByText("Two")).toBeInTheDocument();
    expect(screen.queryByText("One")).toBeNull();

    // Both labels are painted for the 180ms crossfade; the old one is dropped.
    await waitFor(() => expect(surface.querySelectorAll(".ring-art")).toHaveLength(2));
    expect(surface.querySelector(".ring-art.is-crossfading-in")).not.toBeNull();
    await waitFor(() => expect(surface.querySelectorAll(".ring-art")).toHaveLength(1));
    expect(surface.querySelector('.ring-art[src="cover://cv2?s=detail"]')).not.toBeNull();

    // A track change is data only: never a transport command.
    expect(call).not.toHaveBeenCalledWith("player_control", expect.anything());
    expect(call).not.toHaveBeenCalledWith("queue_command", expect.anything());
  });
});

describe("ImmersivePlayer appearance host (task 5.3)", () => {
  beforeEach(() => {
    playerStore.setImmersiveOpen(false);
    playerStore.setFocusOpen(false);
    document.body.classList.remove(
      "player-mode-open",
      "lyrics-focus-open",
      "player-mode-entering",
      "player-mode-closing",
    );
  });

  it.each([
    ["echo-vinyl", "light"],
    ["echo-vinyl", "dark"],
    ["echo-square", "light"],
    ["echo-square", "dark"],
  ] as const)("keeps the real Provider document state for %s × %s", async (themeId, style) => {
    mockService({ hasCover: false });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({ currentQueueEntryId: "e1", currentSongId: "s1", queueRevision: 0 }),
    );
    const theme = resolveBuiltInTheme(themeId);
    const expected = calculateThemeTokens(theme, style);

    render(
      <AppearanceProvider
        initialAppearance={resolveAppearance({
          selectedThemeId: themeId,
          immersiveBackgroundStyle: style,
        })}
      >
        <ImmersivePlayer />
      </AppearanceProvider>,
    );

    expect(await screen.findByTestId("immersive")).toHaveAttribute("role", "dialog");
    expect(document.documentElement.dataset.echoTheme).toBe(themeId);
    expect(document.documentElement.dataset.artworkKind).toBe(theme.immersive.artwork.kind);
    expect(document.documentElement.dataset.immersiveBackgroundStyle).toBe(style);
    expect(document.documentElement.style.getPropertyValue("--workspace-background")).toBe(
      expected["--workspace-background"],
    );
    expect(document.documentElement.style.getPropertyValue("--player-background")).toBe(
      expected["--player-background"],
    );
    expect(document.documentElement.style.getPropertyValue("--player-on")).toBe(
      expected["--player-on"],
    );
    expect(document.documentElement.style.getPropertyValue("--lyric-alpha-1")).toBe(
      expected["--lyric-alpha-1"],
    );
  });
});
