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
 * 11.6/7.3: the dedicated titlebar button rearranges the same surface for
 *        lyrics focus. Escape is inert while focused, collapse always closes,
 *        and manual reading holds until the next current-line/track boundary.
 */

import {
  act,
  fireEvent,
  render as renderWithTestingLibrary,
  screen,
  waitFor,
} from "@testing-library/react";
import type { ReactElement, ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { invalidateCovers } from "../../app/coverArt";
import { playerStore, type UiPlayerSnapshot } from "../../player/playerStore";
import { ImmersivePlayer } from "./ImmersivePlayer";
import { CollectionNavigationProvider } from "../library";
import {
  AppearanceContext,
  AppearanceProvider,
  resolveAppearance,
  resolveBuiltInTheme,
} from "../settings";
import type { AppearanceContextValue } from "../settings";
import type { ArtworkSize, BuiltInThemeDefinition } from "../settings";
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

function render(ui: ReactElement) {
  return renderWithTestingLibrary(ui, {
    wrapper: ({ children }: { readonly children: ReactNode }) => (
      <AppearanceProvider>{children}</AppearanceProvider>
    ),
  });
}

function ThemedPlayer({ theme }: { readonly theme: BuiltInThemeDefinition }) {
  const value: AppearanceContextValue = {
    selection: {
      selectedThemeId: theme.id,
      immersiveBackgroundStyle: "light",
    },
    theme,
    selectedThemeId: theme.id,
    immersiveBackgroundStyle: "light",
    selectTheme: async () => true,
    setImmersiveBackgroundStyle: async () => true,
  };
  return (
    <AppearanceContext.Provider value={value}>
      <ImmersivePlayer />
    </AppearanceContext.Provider>
  );
}

function renderTheme(theme: BuiltInThemeDefinition) {
  return renderWithTestingLibrary(<ThemedPlayer theme={theme} />);
}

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
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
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
    // The palette probe consumes the same URL the <img> renders so the
    // origin-clean pixel read and the visible cover cannot diverge.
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

    // The lyrics own the whole block: no source label, local focus toggle,
    // countdown or resume row. The only focus toggle lives in the titlebar.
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

  it("enters focus only from the dedicated button and preserves playback and context", async () => {
    mockService(
      {},
      { source: "embedded", timed: true, lines: [{ seconds: 0, text: "Focus line" }] },
    );
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({ currentQueueEntryId: "e1", currentSongId: "s1", queueRevision: 0 }),
    );
    render(<ImmersivePlayer />);
    const block = await screen.findByTestId("lyrics");
    const toggle = screen.getByRole("button", { name: "进入歌词专注模式" });
    const collapse = screen.getByTestId("close-player-mode");
    expect(toggle).toHaveAttribute("aria-pressed", "false");
    expect(collapse).toHaveAccessibleName("收起播放器");
    expect(block).toHaveAccessibleName("歌词；点击歌词行可定位播放");

    fireEvent.click(toggle);
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(true);
    expect(block).toHaveClass("is-focus");
    expect(block).toHaveFocus();
    expect(screen.getByRole("button", { name: "退出歌词专注模式" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(collapse).toHaveAccessibleName("收起播放器");
    expect(await screen.findByRole("button", { name: "Focus line" })).toHaveAttribute(
      "aria-current",
      "true",
    );
    expect(playerStore.getSnapshot().state).toBe("playing");
    expect(call).not.toHaveBeenCalledWith("player_control", expect.anything());
    expect(call).not.toHaveBeenCalledWith("queue_command", expect.anything());
  });

  it("keeps blank clicks and Enter/Space inert while leaving lyric lines as seek controls", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "K" }] });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({ currentQueueEntryId: "e1", currentSongId: "s1", queueRevision: 0 }),
    );
    render(<ImmersivePlayer />);
    const block = await screen.findByTestId("lyrics");
    expect(block).toHaveAttribute("tabindex", "0");

    fireEvent.click(block);
    fireEvent.keyDown(block, { key: "Enter" });
    fireEvent.keyDown(block, { key: " " });
    expect(playerStore.getUi().focusOpen).toBe(false);

    fireEvent.click(screen.getByRole("button", { name: "进入歌词专注模式" }));
    fireEvent.click(block);
    fireEvent.keyDown(block, { key: "Enter" });
    fireEvent.keyDown(block, { key: " " });
    expect(playerStore.getUi().focusOpen).toBe(true);

    const line = screen.getByRole("button", { name: "K" });
    fireEvent.keyDown(line, { key: "Enter" });
    fireEvent.keyDown(line, { key: " " });
    expect(playerStore.getUi().focusOpen).toBe(true);
    fireEvent.click(line);
    expect(call).toHaveBeenCalledWith("seek", { position: 0 });
    expect(playerStore.getUi().focusOpen).toBe(true);
  });

  it("keeps both portaled actions keyboard reachable inside the immersive focus trap", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "K" }] });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({ currentQueueEntryId: "e1", currentSongId: "s1", queueRevision: 0 }),
    );
    render(<ImmersivePlayer />);
    const block = await screen.findByTestId("lyrics");
    await waitFor(() =>
      expect(screen.getByTestId("immersive")).toHaveAttribute("data-phase", "open"),
    );
    const toggle = screen.getByRole("button", { name: "进入歌词专注模式" });
    const collapse = screen.getByTestId("close-player-mode");

    toggle.focus();
    expect(toggle).toHaveFocus();
    collapse.focus();
    expect(collapse).toHaveFocus();
    fireEvent.keyDown(collapse, { key: "Tab" });
    expect(block).toHaveFocus();
    fireEvent.keyDown(block, { key: "Tab", shiftKey: true });
    expect(collapse).toHaveFocus();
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

  it("keeps focus and the player open on Escape, then closes normally after the dedicated exit", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "X" }] });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({ currentQueueEntryId: "e1", currentSongId: "s1", queueRevision: 0 }),
    );
    render(<ImmersivePlayer />);
    await screen.findByTestId("lyrics");
    await waitFor(() =>
      expect(screen.getByTestId("immersive")).toHaveAttribute("data-phase", "open"),
    );
    fireEvent.click(screen.getByRole("button", { name: "进入歌词专注模式" }));

    fireEvent.keyDown(window, { key: "Escape" });
    expect(playerStore.getUi().focusOpen).toBe(true);
    expect(playerStore.getUi().immersiveOpen).toBe(true);
    expect(screen.getByTestId("immersive")).toHaveAttribute("data-phase", "open");
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(true);

    fireEvent.click(screen.getByRole("button", { name: "退出歌词专注模式" }));
    expect(playerStore.getUi().focusOpen).toBe(false);
    fireEvent.keyDown(window, { key: "Escape" });
    expect(playerStore.getUi().immersiveOpen).toBe(false);
    expect(screen.getByTestId("immersive")).toHaveAttribute("data-phase", "closing");
    await waitFor(() => expect(screen.queryByTestId("immersive")).not.toBeInTheDocument());
  });

  it("always collapses the whole player from focus via the unchanged collapse button", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "X" }] });
    playerStore.setImmersiveOpen(true);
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
    fireEvent.click(screen.getByRole("button", { name: "进入歌词专注模式" }));

    const collapse = screen.getByTestId("close-player-mode");
    expect(collapse).toHaveAccessibleName("收起播放器");
    fireEvent.click(collapse);
    expect(playerStore.getUi().immersiveOpen).toBe(false);
    expect(playerStore.getUi().focusOpen).toBe(false);
    expect(screen.getByTestId("immersive")).toHaveAttribute("data-phase", "closing");
    await waitFor(() => expect(screen.queryByTestId("immersive")).not.toBeInTheDocument());
  });

  it("restores the ordinary layout through the same button without remounting the surface", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "Line A" }] });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({ currentQueueEntryId: "e1", currentSongId: "s1", queueRevision: 0 }),
    );
    render(<ImmersivePlayer />);
    const block = await screen.findByTestId("lyrics");
    const surface = screen.getByTestId("immersive");
    await waitFor(() => expect(surface).toHaveAttribute("data-phase", "open"));

    fireEvent.click(screen.getByRole("button", { name: "进入歌词专注模式" }));
    fireEvent.click(screen.getByRole("button", { name: "退出歌词专注模式" }));
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(false);
    expect(block).not.toHaveClass("is-focus");
    expect(screen.getByTestId("immersive")).toBe(surface);
    expect(surface).toHaveAttribute("data-phase", "open");
    expect(screen.getByRole("button", { name: "进入歌词专注模式" })).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(screen.getByTestId("close-player-mode")).toHaveAccessibleName("收起播放器");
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

    await screen.findByTestId("lyrics");
    fireEvent.click(screen.getByRole("button", { name: "进入歌词专注模式" }));
    expect(document.body.classList.contains("lyrics-focus-open")).toBe(true);
    expect(screen.getByText("plain line")).toBeInTheDocument();
  });

  it("accepts wheel, touch and scrolling keys without legacy controls or focus toggles", async () => {
    mockService({}, { source: "embedded", timed: true, lines: [{ seconds: 0, text: "A" }] });
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({ currentQueueEntryId: "e1", currentSongId: "s1", queueRevision: 0 }),
    );
    render(<ImmersivePlayer />);
    const block = await screen.findByTestId("lyrics");

    fireEvent.wheel(block, { deltaY: 120 });
    fireEvent.touchMove(block);
    fireEvent.keyDown(block, { key: "PageDown" });
    fireEvent.scroll(block);
    expect(screen.queryByText("回到当前行")).not.toBeInTheDocument();
    expect(document.querySelector(".lyrics-resume")).not.toBeInTheDocument();
    expect(playerStore.getUi().focusOpen).toBe(false);

    fireEvent.keyDown(screen.getByRole("button", { name: "A" }), { key: " " });
    expect(playerStore.getUi().focusOpen).toBe(false);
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

describe("ImmersiveArtwork (task 6.2)", () => {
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

  function publishArtworkSong(state: UiPlayerSnapshot["state"] = "playing") {
    playerStore.setImmersiveOpen(true);
    playerStore.publish(
      makeSnapshot({
        state,
        currentQueueEntryId: "e1",
        currentSongId: "s1",
        queueLen: 3,
        queueRevision: 7,
      }),
    );
  }

  it.each(["echo-vinyl", "echo-square"] as const)(
    "renders the declared artwork form for %s through the real player",
    async (themeId) => {
      mockService({ title: "Declared shape", hasCover: false });
      publishArtworkSong();
      const theme = resolveBuiltInTheme(themeId);
      renderTheme(theme);
      const stage = await screen.findByTestId("now-playing-cover");
      expect(stage).toHaveAttribute("data-artwork-kind", theme.immersive.artwork.kind);
      expect(stage).toHaveAttribute("data-artwork-size", "medium");
      if (theme.immersive.artwork.kind === "vinyl") {
        expect(stage.querySelector(".playing-cover")).not.toBeNull();
        expect(screen.getByTestId("tonearm")).toBeInTheDocument();
        expect(stage.querySelector(".square-cover")).toBeNull();
      } else {
        expect(screen.getByTestId("square-cover")).toBeInTheDocument();
        expect(stage.querySelector(".playing-cover, .vinyl-ring, .tonearm")).toBeNull();
      }
    },
  );

  it("renders the complete vinyl geometry, materials and metallic tonearm", async () => {
    mockService({ hasCover: false });
    publishArtworkSong("paused");
    renderTheme(resolveBuiltInTheme("echo-vinyl"));
    const stage = await screen.findByTestId("now-playing-cover");
    const disc = stage.querySelector<HTMLElement>(".playing-cover")!;
    const ring = screen.getByTestId("vinyl-ring");
    const tonearm = screen.getByTestId("tonearm");

    expect(ring).toHaveAttribute("data-cover-diameter-percent", "56");
    expect(ring.style.inset).toBe("22%");
    expect(100 - 2 * Number.parseFloat(ring.style.inset)).toBe(56);
    expect(ring.style.animationDuration).toBe("12000ms");
    expect(tonearm.style.top).toBe("-21%");
    expect(disc).not.toHaveClass("is-playing");
    for (const attribute of [
      "data-concentric-grooves",
      "data-track-separators",
      "data-rim",
      "data-sector-reflection",
    ]) {
      expect(disc).toHaveAttribute(attribute, "true");
    }
    expect(tonearm.querySelector(".tonearm-pivot-center")).toHaveAttribute("r", "26");
    expect(tonearm.querySelector(".tonearm-hub")).toHaveAttribute("r", "16");
    expect(tonearm.querySelector(".tonearm-counterweight")).not.toBeNull();
    expect(tonearm.querySelector(".tonearm-cartridge")).not.toBeNull();
    expect(tonearm.querySelector(".tonearm-stylus")).not.toBeNull();
    expect(tonearm.querySelector(".tonearm-arm-highlight")).toHaveAttribute(
      "stroke-opacity",
      "0.58",
    );
    expect(tonearm.querySelectorAll('path[stroke="url(#tonearm-metal)"]')).toHaveLength(2);
    expect(stage.querySelector(".vinyl-spindle")).not.toBeNull();

    act(() => publishArtworkSong("playing"));
    expect(disc).toHaveClass("is-playing");
    expect(ring.style.animationDuration).toBe("12000ms");
  });

  it.each([
    ["playing", "playing", "scale(1)"],
    ["paused", "paused", "scale(0.82)"],
    ["stopped", "stopped", "scale(0.82)"],
    ["loading", "idle", "scale(0.82)"],
  ] as const)(
    "uses the declared square scale for %s → %s",
    async (snapshotState, playbackState, scale) => {
      mockService({ hasCover: false });
      publishArtworkSong(snapshotState);
      renderTheme(resolveBuiltInTheme("echo-square"));
      const cover = await screen.findByTestId("square-cover");
      const stage = screen.getByTestId("now-playing-cover");
      expect(stage).toHaveAttribute("data-playback-state", playbackState);
      expect(cover.style.transform).toBe(scale);
      expect(cover.style.borderRadius).toBe("24px");
      expect(cover.style.transition).toBe("transform 220ms cubic-bezier(0.2, 0, 0, 1)");
      expect(cover.style.animationName).toBe("");
      expect(stage.querySelector(".tonearm, .vinyl-ring, .playing-cover")).toBeNull();
    },
  );

  it.each([
    ["small", "320px"],
    ["medium", "410px"],
    ["large", "480px"],
  ] as const)("gives square %s artwork a deterministic stage size", async (size, expected) => {
    mockService({ hasCover: false });
    publishArtworkSong("paused");
    const base = resolveBuiltInTheme("echo-square");
    const theme: BuiltInThemeDefinition = {
      ...base,
      immersive: {
        ...base.immersive,
        artwork: { ...base.immersive.artwork, size: size as ArtworkSize },
      },
    };
    renderTheme(theme);
    const stage = await screen.findByTestId("now-playing-cover");
    expect(stage).toHaveAttribute("data-artwork-size", size);
    expect(stage.style.getPropertyValue("--artwork-stage-size")).toBe(expected);
  });

  it.each(["echo-vinyl", "echo-square"] as const)(
    "shows a no-cover placeholder and handles image onError for %s",
    async (themeId) => {
      mockService({ hasCover: false });
      publishArtworkSong("paused");
      const { unmount } = renderTheme(resolveBuiltInTheme(themeId));
      const fallback = await screen.findByTestId("artwork-fallback");
      expect(fallback).toHaveClass(
        themeId === "echo-vinyl" ? "vinyl-ring-fallback" : "square-cover-fallback",
      );
      unmount();
      invalidateCovers();

      mockService({ hasCover: true, coverKeys: { s1: "broken-cover" } });
      publishArtworkSong("paused");
      renderTheme(resolveBuiltInTheme(themeId));
      const image = await waitFor(() => {
        const found = screen.getByTestId("now-playing-cover").querySelector("img.ring-art");
        if (!found) throw new Error("artwork not rendered");
        return found;
      });
      fireEvent.error(image);
      expect(await screen.findByTestId("artwork-fallback")).toBeInTheDocument();
      expect(vi.mocked(useArtworkTint)).toHaveBeenLastCalledWith("broken-cover", null, false);
      await waitFor(() =>
        expect(screen.getByTestId("now-playing-cover").querySelector("img.ring-art")).toBeNull(),
      );
    },
  );

  it("crossfades square artwork without remounting the surface or changing the queue", async () => {
    call.mockReset();
    call.mockImplementation((async (cmd: string, ...rest: unknown[]) => {
      const songId = (rest[0] as Record<string, unknown>)?.songId;
      if (cmd === "song_detail") {
        return { songId, title: songId === "s1" ? "Square one" : "Square two", hasCover: true };
      }
      if (cmd === "get_lyrics") {
        return { source: null, timed: false, lines: [], plainText: "", parseError: null };
      }
      if (cmd === "song_cover_keys") return { s1: "square-cv1", s2: "square-cv2" };
      return undefined;
    }) as never);
    publishArtworkSong("paused");
    const { rerender } = renderTheme(resolveBuiltInTheme("echo-square"));
    const surface = await screen.findByTestId("immersive");
    const stage = screen.getByTestId("now-playing-cover");
    await waitFor(() =>
      expect(stage.querySelector('img[src="cover://square-cv1?s=detail"]')).not.toBeNull(),
    );
    const before = playerStore.getSnapshot();
    call.mockClear();

    act(() => {
      playerStore.publish(
        makeSnapshot({
          state: "paused",
          currentQueueEntryId: "e2",
          currentSongId: "s2",
          queueLen: 3,
          queueRevision: 7,
        }),
      );
      rerender(<ThemedPlayer theme={resolveBuiltInTheme("echo-square")} />);
    });
    expect(await screen.findByText("Square two")).toBeInTheDocument();
    expect(screen.getByTestId("immersive")).toBe(surface);
    expect(screen.getByTestId("now-playing-cover")).toBe(stage);
    await waitFor(() => expect(stage.querySelectorAll(".ring-art")).toHaveLength(2));
    expect(stage.querySelector(".ring-art.is-crossfading-in")).not.toBeNull();
    expect(stage.querySelector(".ring-art.is-crossfading-out")).not.toBeNull();
    await waitFor(() => expect(stage.querySelectorAll(".ring-art")).toHaveLength(1));
    expect(stage.querySelector('img[src="cover://square-cv2?s=detail"]')).not.toBeNull();
    expect(playerStore.getSnapshot()).toEqual({
      ...before,
      currentQueueEntryId: "e2",
      currentSongId: "s2",
    });
    expect(call).not.toHaveBeenCalledWith("player_control", expect.anything());
    expect(call).not.toHaveBeenCalledWith("queue_command", expect.anything());
  });

  it("keeps song identity, queue and surface stable across form and playback changes", async () => {
    mockService({ title: "Stable identity", hasCover: false });
    publishArtworkSong("playing");
    const { rerender } = renderTheme(resolveBuiltInTheme("echo-vinyl"));
    const surface = await screen.findByTestId("immersive");
    const stage = screen.getByTestId("now-playing-cover");
    const before = playerStore.getSnapshot();
    call.mockClear();

    rerender(<ThemedPlayer theme={resolveBuiltInTheme("echo-square")} />);
    expect(screen.getByTestId("immersive")).toBe(surface);
    expect(screen.getByTestId("now-playing-cover")).toBe(stage);
    expect(screen.getByTestId("square-cover")).toBeInTheDocument();
    expect(stage.querySelector(".tonearm, .vinyl-ring")).toBeNull();
    act(() => publishArtworkSong("paused"));
    expect(screen.getByTestId("immersive")).toBe(surface);
    expect(screen.getByTestId("square-cover").style.transform).toBe("scale(0.82)");
    expect(playerStore.getSnapshot()).toEqual({ ...before, state: "paused" });
    expect(call).not.toHaveBeenCalledWith("player_control", expect.anything());
    expect(call).not.toHaveBeenCalledWith("queue_command", expect.anything());
    expect(call.mock.calls.filter(([cmd]) => cmd === "song_detail")).toHaveLength(0);
  });

  it("changes only the inner square transform while outer geometry and lyrics stay fixed", async () => {
    mockService(
      { title: "Fixed geometry", hasCover: false },
      { source: "embedded", timed: true, lines: [{ seconds: 0, text: "Stable lyric" }] },
    );
    const rect = (left: number, top: number, width: number, height: number) =>
      ({
        left,
        top,
        width,
        height,
        right: left + width,
        bottom: top + height,
        x: left,
        y: top,
        toJSON: () => ({}),
      }) as DOMRect;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.classList.contains("artwork-stage")) return rect(100, 120, 410, 410);
      if (this.classList.contains("lyrics")) return rect(600, 200, 500, 400);
      if (this.classList.contains("now-playing-popover")) return rect(0, 0, 1280, 800);
      return rect(0, 0, 100, 40);
    });
    publishArtworkSong("playing");
    renderTheme(resolveBuiltInTheme("echo-square"));
    const stage = await screen.findByTestId("now-playing-cover");
    const lyrics = await screen.findByTestId("lyrics");
    const stageBefore = stage.getBoundingClientRect();
    const lyricsBefore = lyrics.getBoundingClientRect();
    const geometry = (value: DOMRect) => [value.left, value.top, value.width, value.height];
    expect(stage.style.transform).toBe("");
    expect(stage.style.width).toBe("");
    expect(stage.style.height).toBe("");

    act(() => publishArtworkSong("paused"));
    expect(screen.getByTestId("square-cover").style.transform).toBe("scale(0.82)");
    expect(geometry(stage.getBoundingClientRect())).toEqual(geometry(stageBefore));
    expect(geometry(lyrics.getBoundingClientRect())).toEqual(geometry(lyricsBefore));
    expect(stage.style.transform).toBe("");
    expect(stage.style.width).toBe("");
    expect(stage.style.height).toBe("");
    expect(lyrics.style.transform).toBe("");
  });

  it("reaches square scale immediately under reduced motion while vinyl keeps its spin declaration", async () => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query.includes("prefers-reduced-motion"),
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    }));
    mockService({ hasCover: false });
    publishArtworkSong("paused");
    const { unmount } = renderTheme(resolveBuiltInTheme("echo-square"));
    const square = await screen.findByTestId("square-cover");
    expect(square.style.transition).toBe("transform 0ms cubic-bezier(0.2, 0, 0, 1)");
    expect(square.style.transform).toBe("scale(0.82)");
    act(() => publishArtworkSong("playing"));
    expect(square.style.transition).toBe("transform 0ms cubic-bezier(0.2, 0, 0, 1)");
    expect(square.style.transform).toBe("scale(1)");
    unmount();

    publishArtworkSong("playing");
    renderTheme(resolveBuiltInTheme("echo-vinyl"));
    const ring = await screen.findByTestId("vinyl-ring");
    expect(ring.style.animationDuration).toBe("12000ms");
    expect(screen.getByTestId("now-playing-cover").querySelector(".playing-cover")).toHaveClass(
      "is-playing",
    );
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

    renderWithTestingLibrary(<ImmersivePlayer />, {
      wrapper: ({ children }: { readonly children: ReactNode }) => (
        <AppearanceProvider
          initialAppearance={resolveAppearance({
            selectedThemeId: themeId,
            immersiveBackgroundStyle: style,
          })}
        >
          {children}
        </AppearanceProvider>
      ),
    });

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
