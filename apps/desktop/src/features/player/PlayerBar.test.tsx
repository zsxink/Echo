/**
 * PlayerBar tests — temporary playback item identification and import (task 11.7).
 *
 * Verifies:
 *  - Temporary items do not carry a visible "临时" badge.
 *  - The persistent player bar exposes a small "导入" button only for
 *    file-browser temporary playback.
 *  - The import button sends the `import_current_temporary_file` command.
 *  - Library songs (with a currentSongId) do NOT show the import button or badge.
 */

import { act, render, screen, fireEvent, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createRef } from "react";

import { PlayerBar } from "./PlayerBar";
import { PlayerProgress } from "./PlayerProgress";
import { playerStore } from "../../player/playerStore";
import type { UiPlayerSnapshot, UiQueueProjection } from "../../player/playerStore";
import { invalidateCovers } from "../../app/coverArt";
import { CollectionNavigationProvider } from "../library";

// Bridge calls are mocked globally by setup.ts; capture them for assertion.
let capturedInvoke: ReturnType<typeof vi.fn>;

beforeEach(async () => {
  // Get a reference to the mocked invoke so we can inspect calls.
  const tauriCore = await import("@tauri-apps/api/core");
  capturedInvoke = (tauriCore as unknown as { invoke: ReturnType<typeof vi.fn> }).invoke;
  capturedInvoke.mockClear();
  invalidateCovers();

  // Reset the player store to the stopped/empty state.
  playerStore.publish({
    state: "stopped",
    position: null,
    duration: null,
    volume: 1,
    muted: false,
    currentQueueEntryId: null,
    currentSongId: null,
    queueLen: 0,
    mode: "sequential",
    currentTitle: null,
    currentCanImport: false,
    queueRevision: 0,
  });
  playerStore.setQueueOpen(false);
  playerStore.setImmersiveOpen(false);
  playerStore.setFocusOpen(false);
});

/** Helper: publish a snapshot and render the bar. */
function renderWithSnapshot(snapshot: Partial<UiPlayerSnapshot> = {}) {
  const full: UiPlayerSnapshot = {
    state: "playing",
    position: 30,
    duration: 120,
    volume: 0.8,
    muted: false,
    currentQueueEntryId: "entry-1",
    currentSongId: null,
    queueLen: 1,
    mode: "sequential",
    currentTitle: "晴天.mp3",
    currentCanImport: true,
    queueRevision: 0,
    ...snapshot,
  };
  playerStore.publish(full);
  return render(<PlayerBar />);
}

describe("PlayerBar (task 11.7) — temporary item label", () => {
  it("does not show a 临时 badge when the current entry is temporary", () => {
    renderWithSnapshot();
    expect(screen.queryByLabelText("临时播放项")).not.toBeInTheDocument();
  });

  it("shows a small 导入 button only for a temporary item", () => {
    renderWithSnapshot();
    expect(screen.getByRole("button", { name: "导入" })).toBeInTheDocument();
  });

  it("does NOT show the 临时 badge for a library song", () => {
    renderWithSnapshot({
      currentSongId: "song-abc",
      currentCanImport: false,
      currentTitle: null,
      queueRevision: 0,
    });
    expect(screen.queryByLabelText("临时播放项")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "导入" })).not.toBeInTheDocument();
  });

  it("imports the current temporary file when clicked", async () => {
    renderWithSnapshot();
    capturedInvoke.mockResolvedValueOnce({
      kind: "imported",
      operationId: "operation-1",
      songId: "song-imported",
      relativePath: "media/song.mp3",
      renamed: false,
      lyrics: { kind: "none" },
    });
    fireEvent.click(screen.getByRole("button", { name: "导入" }));
    expect(capturedInvoke).toHaveBeenCalledWith("import_current_temporary_file", {});
    expect(await screen.findByTestId("player-import-result")).toHaveTextContent("已导入到音乐库");
  });

  it("shows 导入中 and ignores repeated clicks until the request completes", async () => {
    let resolveImport: (value: unknown) => void = () => undefined;
    capturedInvoke.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveImport = resolve;
        }),
    );
    renderWithSnapshot();

    const button = screen.getByRole("button", { name: "导入" });
    fireEvent.click(button);
    expect(button).toBeDisabled();
    expect(button).toHaveTextContent("导入中…");
    fireEvent.click(button);
    expect(
      capturedInvoke.mock.calls.filter(([command]) => command === "import_current_temporary_file"),
    ).toHaveLength(1);

    resolveImport({
      kind: "duplicate",
      existingSongId: "song-existing",
    });
    expect(await screen.findByTestId("player-import-result")).toHaveTextContent(
      "音乐库已有相同歌曲",
    );
  });

  it.each([
    ["skipped", "不支持的格式，未导入"],
    ["savedPending", "音乐已保存，等待恢复；无需重新导入"],
    ["failed", "导入失败"],
  ])("shows a non-success result without claiming an import (%s)", async (kind, message) => {
    capturedInvoke.mockResolvedValueOnce({ kind });
    renderWithSnapshot();

    fireEvent.click(screen.getByRole("button", { name: "导入" }));
    expect(await screen.findByTestId("player-import-result")).toHaveTextContent(message);
  });
});

describe("PlayerBar — empty queue", () => {
  it("never prints 未在播放 — the four regions still draw", () => {
    render(<PlayerBar />);
    expect(screen.queryByText("未在播放")).not.toBeInTheDocument();
    expect(screen.getByTestId("playerbar")).toHaveAttribute("data-empty", "true");
    // 当前播放区: the empty song slot, not a sentence.
    expect(screen.getByTestId("now-playing-trigger")).toBeDisabled();
    for (const trigger of screen.getAllByRole("button", { name: "当前没有播放歌曲" })) {
      expect(trigger).toBeDisabled();
    }
    // 传输控制区 / 音频与队列区 are still there.
    expect(screen.getByRole("button", { name: "上一首" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "下一首" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "列表循环" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "显示播放队列" })).toBeInTheDocument();
    expect(screen.getByRole("slider", { name: "音量" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "导入" })).not.toBeInTheDocument();
  });

  it("disables track-specific transport but keeps global controls live", () => {
    render(<PlayerBar />);
    expect(screen.getByRole("button", { name: "上一首" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "播放" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "下一首" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "喜欢当前歌曲" })).toBeDisabled();
    expect(screen.getByRole("slider", { name: "播放进度" })).toBeDisabled();
    // These controls do not need a current track. Mode remains selectable so
    // the next queued song starts with the user's chosen playback behavior.
    expect(screen.getByRole("button", { name: "列表循环" })).toBeEnabled();
    capturedInvoke.mockResolvedValueOnce(null);
    fireEvent.click(screen.getByRole("button", { name: "列表循环" }));
    expect(capturedInvoke).toHaveBeenCalledWith("player_control", { action: "mode:shuffle" });
    // Neither of these depends on the current track either.
    expect(screen.getByRole("slider", { name: "音量" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "显示播放队列" })).toBeEnabled();
  });

  it("has no data-empty flag while a track is current", () => {
    // The default snapshot is mid-playback, so the transport reads 暂停.
    renderWithSnapshot();
    expect(screen.getByTestId("playerbar")).not.toHaveAttribute("data-empty");
    expect(screen.getByRole("button", { name: "暂停" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "上一首" })).toBeEnabled();
  });

  it("disables seeking until the current track has a usable duration", () => {
    renderWithSnapshot({ state: "loading", duration: null, position: null });
    expect(screen.getByRole("slider", { name: "播放进度" })).toBeDisabled();
  });
});

describe("PlayerBar — 内置封面 (内置优先)", () => {
  /** renderWithSnapshot with a real library song id. */
  function renderLibrarySong() {
    return renderWithSnapshot({
      currentSongId: "song-abc",
      currentCanImport: false,
      currentTitle: null,
      queueRevision: 0,
    });
  }

  it("renders the embedded artwork when the backend resolves a key", async () => {
    // @ts-expect-error - the test hook installed by setup.ts
    globalThis.__echoTest.setInvoke("song_cover_keys", { "song-abc": "cv1-abc" });
    // @ts-expect-error - the test hook installed by setup.ts
    globalThis.__echoTest.setInvoke("song_detail", {
      songId: "song-abc",
      relativePath: "a.mp3",
      title: "心房",
      artist: "陈婧霏",
      album: null,
      durationS: 120,
      format: "mp3",
      playCount: 0,
      favorite: false,
      hasCover: true,
      availability: "available",
    });
    const { container } = renderLibrarySong();
    const img = await waitFor(() => {
      const found = container.querySelector<HTMLImageElement>(".mini-cover img");
      if (!found) throw new Error("artwork not rendered yet");
      return found;
    });
    expect(img.getAttribute("src")).toBe("cover://cv1-abc?s=list");
    expect(container.querySelector(".mini-cover")).toHaveClass("has-image");
    // The 当前播放区 shows the real title/artist once `song_detail` answers.
    expect(screen.getByText("心房")).toBeInTheDocument();
    expect(screen.getByText("陈婧霏")).toBeInTheDocument();
  });

  it("renders the embedded artwork for a temporary item (no library song id)", async () => {
    // A file opened from the file browser carries no `songId`, so the bar takes
    // the key straight off the snapshot. The load-failure memory is keyed the
    // same way: keying it on `songId` alone compared the initial `null` with
    // that `null` and silently disabled the artwork of every such file, while
    // the immersive view (same lookup) drew it fine.
    const { container } = renderWithSnapshot({ currentCoverKey: "cv1-temp" });
    const img = await waitFor(() => {
      const found = container.querySelector<HTMLImageElement>(".mini-cover img");
      if (!found) throw new Error("temporary artwork not rendered yet");
      return found;
    });
    expect(img.getAttribute("src")).toBe("cover://cv1-temp?s=list");
    expect(container.querySelector(".mini-cover")).toHaveClass("has-image");
  });

  it("falls back to the vinyl placeholder when a temporary item's artwork breaks", async () => {
    const { container } = renderWithSnapshot({ currentCoverKey: "cv1-broken" });
    const img = await waitFor(() => {
      const found = container.querySelector<HTMLImageElement>(".mini-cover img");
      if (!found) throw new Error("temporary artwork not rendered yet");
      return found;
    });
    fireEvent.error(img);
    await waitFor(() => expect(container.querySelector(".mini-cover img")).toBeNull());
    expect(container.querySelector(".mini-cover")).not.toHaveClass("has-image");
  });

  it("keeps the vinyl placeholder for a song with no embedded artwork", async () => {
    // @ts-expect-error - the test hook installed by setup.ts
    globalThis.__echoTest.setInvoke("song_cover_keys", {});
    const { container } = renderLibrarySong();
    await waitFor(() =>
      expect(capturedInvoke).toHaveBeenCalledWith("song_cover_keys", { songIds: ["song-abc"] }),
    );
    expect(container.querySelector(".mini-cover img")).toBeNull();
    expect(container.querySelector(".mini-cover")).not.toHaveClass("has-image");
  });
});

describe("PlayerBar (task 11.8) — range keyboard stepping", () => {
  beforeEach(() => {
    // @ts-expect-error - the test hook installed by setup.ts
    globalThis.__echoTest.setInvoke("seek", null);
  });

  it("keeps fractional playback positions instead of snapping the thumb to 5 seconds", () => {
    renderWithSnapshot({ state: "paused", position: 32.125 });
    const seek = screen.getByRole("slider", { name: "播放进度" });
    expect(seek).toHaveAttribute("step", "any");
    expect(seek).toHaveValue("32.125");
    expect(seek).toHaveAttribute("min", "0");
    expect(seek).toHaveAttribute("max", "120");
  });

  it("drives the fill from the same position as the native seek thumb", () => {
    const { container } = renderWithSnapshot({ state: "paused", position: 30 });
    const seek = screen.getByRole("slider", { name: "播放进度" });
    const fill = container.querySelector<HTMLElement>(".progress-fill");

    expect(seek).toHaveValue("30");
    // The fill is driven by the shared ticker through a custom property: the
    // frame-rate value never passes through React (design §2.1).
    expect(fill?.style.getPropertyValue("--play-progress")).toBe("0.25");
  });

  it("keeps the composited thumb and fill aligned during playback and a pending seek", () => {
    const { container } = renderWithSnapshot();
    const seek = screen.getByRole("slider", { name: "播放进度" });
    const thumb = seek.previousElementSibling;
    const fill = container.querySelector<HTMLElement>(".progress-fill");
    expect(thumb).toHaveClass("progress-thumb-dot");
    expect(thumb).toHaveAttribute("aria-hidden", "true");
    expect(seek.parentElement?.style.getPropertyValue("--play-progress")).toBe("25%");
    expect(Number(fill?.style.getPropertyValue("--play-progress"))).toBeCloseTo(0.25, 3);

    fireEvent.change(seek, { target: { value: "90" } });
    expect(seek).toHaveValue("90");
    expect(seek.parentElement?.style.getPropertyValue("--play-progress")).toBe("75%");
    expect(Number(fill?.style.getPropertyValue("--play-progress"))).toBeCloseTo(0.75, 6);
    expect(capturedInvoke).toHaveBeenCalledWith("seek", { position: 90 });
  });

  it("keeps sibling player content out of frame-rate position renders", () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
    const frame = vi.spyOn(window, "requestAnimationFrame");
    playerStore.publish({
      state: "playing",
      position: 30,
      duration: 120,
      volume: 1,
      muted: false,
      currentQueueEntryId: "entry-1",
      currentSongId: null,
      queueLen: 1,
      mode: "sequential",
      currentTitle: "晴天.mp3",
      currentCanImport: true,
      queueRevision: 0,
    });

    let siblingRenders = 0;
    function PlayerContent() {
      siblingRenders += 1;
      return <span data-testid="stable-player-content">标题</span>;
    }

    const view = render(
      <>
        <PlayerProgress duration={120} disabled={false} />
        <PlayerContent />
      </>,
    );

    // An element-only surface needs no animation-frame chain.
    expect(frame).not.toHaveBeenCalled();
    act(() => vi.advanceTimersByTime(400));

    // The fill advances at the publish rate, not at frame rate...
    const fill = document.querySelector<HTMLElement>(".progress-fill");
    expect(Number(fill?.style.getPropertyValue("--play-progress"))).toBeCloseTo(30.4 / 120, 5);
    // ...while the range control follows the publish rate, not the frame rate.
    expect(screen.getByRole("slider", { name: "播放进度" })).toHaveValue("30");
    // And nothing in the tree re-rendered.
    expect(siblingRenders).toBe(1);
    view.unmount();
    frame.mockRestore();
    vi.useRealTimers();
  });

  it("uses the library duration so a paused restored track is seekable immediately", async () => {
    // @ts-expect-error - the test hook installed by setup.ts
    globalThis.__echoTest.setInvoke("song_detail", {
      songId: "song-restored",
      relativePath: "restored.flac",
      title: "恢复的歌曲",
      artist: "Echo",
      album: null,
      durationS: 245,
      playCount: 0,
      favorite: false,
      hasCover: false,
      availability: "available",
    });
    renderWithSnapshot({
      state: "paused",
      position: 37.5,
      duration: null,
      currentSongId: "song-restored",
      currentCanImport: false,
      queueRevision: 0,
    });

    await waitFor(() => expect(screen.getByRole("slider", { name: "播放进度" })).toBeEnabled());
    const seek = screen.getByRole("slider", { name: "播放进度" });
    expect(seek).toHaveValue("37.5");
    expect(seek).toHaveAttribute("max", "245");
    const fill = document.querySelector<HTMLElement>(".progress-fill");
    expect(Number(fill?.style.getPropertyValue("--play-progress"))).toBeCloseTo(37.5 / 245, 5);
  });

  it.each([
    ["ArrowRight", 30, 35],
    ["ArrowUp", 30, 35],
    ["ArrowLeft", 30, 25],
    ["ArrowDown", 30, 25],
    ["ArrowLeft", 2, 0],
    ["ArrowRight", 118, 120],
    ["Home", 30, 0],
    ["End", 30, 120],
  ])("seeks with %s from %s to %s seconds", (key, position, expected) => {
    renderWithSnapshot({ state: "paused", position });
    fireEvent.keyDown(screen.getByRole("slider", { name: "播放进度" }), { key });
    expect(capturedInvoke).toHaveBeenCalledWith("seek", { position: expected });
  });

  it("allows dragging to a fractional second", () => {
    renderWithSnapshot({ state: "paused" });
    fireEvent.change(screen.getByRole("slider", { name: "播放进度" }), {
      target: { value: "32.125" },
    });
    expect(capturedInvoke).toHaveBeenCalledWith("seek", { position: 32.125 });
  });

  it("volume range steps by 5% and shares its fill and 10px-thumb state", () => {
    renderWithSnapshot();
    const volume = screen.getByRole("slider", { name: "音量" });
    expect(volume).toHaveAttribute("step", "0.05");
    const line = volume.parentElement;
    expect(line).toHaveClass("volume-line");
    expect(line?.style.getPropertyValue("--volume")).toBe("80%");
    expect(line?.querySelector(".volume-fill")).toHaveStyle({ width: "var(--volume)" });
    expect(line?.querySelector(".volume-thumb")).toHaveStyle({ left: "var(--volume)" });
    expect(line?.querySelector(".volume-thumb")).toHaveAttribute("aria-hidden", "true");
  });

  it("keeps transport, mute and volume commands on their existing typed bridge", () => {
    for (let index = 0; index < 5; index += 1) capturedInvoke.mockResolvedValueOnce(null);
    renderWithSnapshot();
    fireEvent.click(screen.getByRole("button", { name: "暂停" }));
    fireEvent.click(screen.getByRole("button", { name: "上一首" }));
    fireEvent.click(screen.getByRole("button", { name: "下一首" }));
    fireEvent.click(screen.getByRole("button", { name: "静音" }));
    fireEvent.change(screen.getByRole("slider", { name: "音量" }), {
      target: { value: "0.65" },
    });

    expect(capturedInvoke).toHaveBeenCalledWith("player_control", { action: "pause" });
    expect(capturedInvoke).toHaveBeenCalledWith("player_control", { action: "previous" });
    expect(capturedInvoke).toHaveBeenCalledWith("player_control", { action: "next" });
    expect(capturedInvoke).toHaveBeenCalledWith("toggle_mute", {});
    expect(capturedInvoke).toHaveBeenCalledWith("set_volume", { volume: 0.65 });
  });

  it("seek exposes a descriptive aria-valuetext (time based)", () => {
    renderWithSnapshot();
    const seek = screen.getByRole("slider", { name: "播放进度" });
    // position 30 / duration 120 → "0:30 / 2:00"
    expect(seek.getAttribute("aria-valuetext")).toMatch(/0:30/);
  });

  it("announces media status via a live region", () => {
    renderWithSnapshot();
    const status = screen.getByTestId("player-status-text");
    expect(status.textContent).toContain("正在播放");
    expect(status.getAttribute("aria-live")).toBe("polite");
  });
});

/**
 * DP-R12 非沉浸播放模式视觉语义.
 *
 * The persistent bar must show 随机播放 with a *neutral* style: shuffle may not
 * borrow the theme's accent colour, and switching to it (or switching the theme
 * afterwards) must leave the current song and the queue untouched. Selection is
 * carried by readable semantics (`aria-pressed` / `data-mode`), not by paint.
 *
 * The bar paints the theme accent through exactly one class — `.control.active`
 * (styles/player.css), the 喜欢 heart's selected state — and gives
 * `#btn-mode` no colour of its own. So "the mode button never carries
 * `active`" *is* "shuffle is never painted with the accent", and the first test
 * here pins both halves of that in the same render: the heart has the class, the
 * mode button does not.
 */
describe("PlayerBar — 非沉浸播放模式视觉语义 (DP-R12)", () => {
  const MODE_QUEUE: UiQueueProjection["entries"] = [
    {
      entryId: "entry-1",
      songId: null,
      title: "晴天.mp3",
      isCurrent: true,
      failed: false,
      canImport: true,
      blocked: false,
      artist: null,
      durationS: null,
      coverKey: null,
    },
    {
      entryId: "entry-2",
      songId: null,
      title: "夜曲.flac",
      isCurrent: false,
      failed: false,
      canImport: true,
      blocked: false,
      artist: null,
      durationS: null,
      coverKey: null,
    },
  ];

  /** Publish a playing bar in `mode` without re-mounting (the store is external). */
  function publishMode(mode: UiPlayerSnapshot["mode"], overrides: Partial<UiPlayerSnapshot> = {}) {
    // The queue lives on its own slot now: it travels on `player://queue`, not
    // on the position stream (issue #112).
    playerStore.publishQueue({ revision: 1, entries: MODE_QUEUE });
    playerStore.publish({
      state: "playing",
      position: 30,
      duration: 120,
      volume: 0.8,
      muted: false,
      currentQueueEntryId: "entry-1",
      currentSongId: null,
      queueLen: 2,
      currentTitle: "晴天.mp3",
      currentCanImport: true,
      mode,
      queueRevision: 1,
      ...overrides,
    });
  }

  /** The mode control, addressed by the id its own stylesheet targets. */
  function modeButton(): HTMLButtonElement {
    const button = document.querySelector<HTMLButtonElement>("#btn-mode");
    if (!button) throw new Error("#btn-mode is not rendered");
    return button;
  }

  /** Every control action the bar asked the backend to perform. */
  const controlActions = () =>
    capturedInvoke.mock.calls
      .filter(([command]) => command === "player_control")
      .map(([, args]) => (args as { action: string }).action);

  function renderWithTheme(theme: string) {
    return render(
      <div data-echo-theme={theme}>
        <PlayerBar />
      </div>,
    );
  }

  it("keeps the theme accent on the 喜欢 heart, never on the mode button", async () => {
    // @ts-expect-error - the test hook installed by setup.ts
    globalThis.__echoTest.setInvoke("song_cover_keys", {});
    // @ts-expect-error - the test hook installed by setup.ts
    globalThis.__echoTest.setInvoke("song_detail", {
      songId: "song-abc",
      relativePath: "a.mp3",
      title: "晴天",
      artist: "Echo Unit",
      album: null,
      durationS: 120,
      format: "mp3",
      playCount: 0,
      favorite: true,
      hasCover: false,
      availability: "available",
    });
    publishMode("shuffle", {
      currentSongId: "song-abc",
      currentTitle: null,
      currentCanImport: false,
    });
    render(<PlayerBar />);

    // The bar paints the theme accent through exactly one selected class —
    // `.control.active` (styles/player.css) — and the 喜欢 heart owns it. This
    // is the control the spec calls 已定义为强调的选中语义.
    const heart = await screen.findByRole("button", { name: "取消喜欢当前歌曲" });
    expect(heart).toHaveClass("active");

    // 随机播放 is just as "on" — it says so readably — but it must not borrow
    // that class, which is what keeps the accent off it under any theme.
    expect(modeButton()).toHaveAttribute("aria-pressed", "true");
    expect(modeButton()).not.toHaveClass("active");
    expect(modeButton().className).toBe("control");
  });

  it("switches to 随机播放 with a neutral button and leaves the queue alone", () => {
    // `Once`, not a standing implementation: the latter would outlive this test
    // and answer every later `invoke` (including `song_detail`) with null.
    capturedInvoke.mockResolvedValueOnce(null);
    publishMode("sequential");
    render(<PlayerBar />);

    expect(modeButton()).toHaveAttribute("data-mode", "sequential");
    expect(modeButton()).toHaveAttribute("aria-pressed", "false");
    expect(modeButton()).toHaveAccessibleName("列表循环");

    fireEvent.click(modeButton());

    // The switch is a mode change and nothing else — no queue command is issued.
    expect(controlActions()).toEqual(["mode:shuffle"]);
    expect(capturedInvoke).not.toHaveBeenCalledWith("queue_command", expect.anything());

    // The backend confirms 随机播放; the bar adopts it without borrowing paint.
    act(() => publishMode("shuffle"));

    expect(modeButton()).toHaveAttribute("data-mode", "shuffle");
    // 可读语义表明随机播放已选中 …
    expect(modeButton()).toHaveAttribute("aria-pressed", "true");
    expect(modeButton()).toHaveAccessibleName("随机播放");
    // … while the glyph itself stays neutral (no accent-bearing class).
    expect(modeButton().className).toBe("control");
    expect(screen.getByTestId("player-status-text").textContent).toContain("随机播放");
    // The current item is the one the switch started from.
    expect(screen.getByTestId("now-playing-trigger")).toHaveTextContent("晴天.mp3");
  });

  it("keeps 随机播放 neutral while the theme changes", () => {
    publishMode("shuffle");
    const { rerender } = renderWithTheme("echo-vinyl");

    expect(modeButton()).toHaveAttribute("data-mode", "shuffle");
    expect(modeButton()).toHaveAttribute("aria-pressed", "true");
    const before = modeButton().outerHTML;

    rerender(
      <div data-echo-theme="echo-square">
        <PlayerBar />
      </div>,
    );

    // The control is theme-independent: not a single attribute moved.
    expect(modeButton().outerHTML).toBe(before);
    expect(modeButton()).not.toHaveClass("active");
    expect(modeButton()).toHaveAttribute("data-mode", "shuffle");
    expect(modeButton().className).toBe("control");
    expect(screen.getByTestId("now-playing-trigger")).toHaveTextContent("晴天.mp3");
  });
});

/**
 * fix-queue-trigger-toggle — the trigger's accessible name has to track the panel
 * state, so a screen reader is told which action the button performs next.
 */
describe("PlayerBar queue trigger (fix-queue-trigger-toggle)", () => {
  it("names the queue button by the action it performs next", () => {
    render(<PlayerBar />);
    const trigger = screen.getByTestId("queue-trigger");
    expect(trigger).toHaveAccessibleName("显示播放队列");
    expect(trigger).toHaveAttribute("aria-expanded", "false");

    act(() => playerStore.setQueueOpen(true));
    expect(trigger).toHaveAccessibleName("隐藏播放队列");
    expect(trigger).toHaveAttribute("aria-expanded", "true");

    act(() => playerStore.setQueueOpen(false));
    expect(trigger).toHaveAccessibleName("显示播放队列");
  });

  it("forwards the shared trigger ref to the queue button", () => {
    const queueTriggerRef = createRef<HTMLButtonElement>();
    render(<PlayerBar queueTriggerRef={queueTriggerRef} />);
    expect(queueTriggerRef.current).toBe(screen.getByTestId("queue-trigger"));
  });
});

/**
 * Issue #118 — the 当前播放区 carries the artist as a navigation link.
 *
 * The card used to be one `<button>`, which cannot hold a second control. It is
 * now a container: the cover+title remain the 展开 entry point (`aria-expanded`
 * intact) and the artist link is its sibling, so neither nests in the other.
 */
describe("PlayerBar artist link (issue #118)", () => {
  function renderInProvider(overrides: Partial<UiPlayerSnapshot> = {}) {
    const openArtist = vi.fn();
    const openAlbum = vi.fn();
    playerStore.publish({
      state: "playing",
      position: 30,
      duration: 120,
      volume: 0.8,
      muted: false,
      currentQueueEntryId: "entry-1",
      currentSongId: "song-abc",
      queueLen: 3,
      mode: "sequential",
      currentTitle: null,
      currentCanImport: false,
      queueRevision: 0,
      ...overrides,
    });
    // @ts-expect-error - the test hook installed by setup.ts
    globalThis.__echoTest.setInvoke("song_detail", {
      songId: "song-abc",
      relativePath: "a.mp3",
      title: "心房",
      artist: "陈婧霏",
      album: "猩红",
      artistKey: "陈婧霏",
      albumKey: "猩红",
      durationS: 120,
      playCount: 0,
      favorite: false,
      hasCover: false,
      availability: "available",
    });
    render(
      <CollectionNavigationProvider openArtist={openArtist} openAlbum={openAlbum}>
        <PlayerBar />
      </CollectionNavigationProvider>,
    );
    return { openArtist, openAlbum };
  }

  it("still opens the immersive player from the expand entry", async () => {
    renderInProvider();
    await screen.findByRole("button", { name: "查看歌手 陈婧霏" });

    const expand = screen.getByTestId("now-playing-trigger");
    expect(expand).toHaveAttribute("aria-expanded", "false");
    // 展开入口与歌手链接是并列控件：一个 button 不能包含另一个（HTML 与键盘
    // 契约都不允许），两者各占一处可聚焦位置。
    const artistLink = screen.getByRole("button", { name: "查看歌手 陈婧霏" });
    expect(artistLink).toHaveClass("player-track-artist-link");
    expect(artistLink).toHaveAttribute("title", "查看歌手");
    expect(expand).toHaveClass("player-track-title-btn");
    expect(expand.contains(artistLink)).toBe(false);
    expect(artistLink.contains(expand)).toBe(false);
    expect(screen.getAllByRole("button", { name: "展开当前歌曲详情" })).toHaveLength(2);
    expect(screen.queryByText("猩红")).not.toBeInTheDocument();
    fireEvent.click(expand);

    expect(playerStore.getUi().immersiveOpen).toBe(true);
    expect(expand).toHaveAttribute("aria-expanded", "true");
  });

  it("navigates to the artist without touching playback, the current song or the queue", async () => {
    const { openArtist } = renderInProvider();
    await screen.findByRole("button", { name: "查看歌手 陈婧霏" });
    const before = playerStore.getSnapshot();
    act(() => {
      playerStore.setQueueOpen(true);
      playerStore.setImmersiveOpen(true);
      playerStore.setFocusOpen(true);
    });
    capturedInvoke.mockClear();

    fireEvent.click(screen.getByRole("button", { name: "查看歌手 陈婧霏" }));

    expect(openArtist).toHaveBeenCalledWith("陈婧霏");
    expect(playerStore.getSnapshot()).toEqual(before);
    // No transport command left the bar for a navigation gesture.
    expect(capturedInvoke).not.toHaveBeenCalledWith("player_control", expect.anything());
    expect(playerStore.getUi().immersiveOpen).toBe(false);
    expect(playerStore.getUi().focusOpen).toBe(false);
    expect(playerStore.getUi().queueOpen).toBe(false);
    expect(playerStore.getUi().effectsOpen).toBe(false);
  });

  it("keeps the plain subline for a temporary item", () => {
    playerStore.publish({
      state: "playing",
      position: 0,
      duration: 120,
      volume: 1,
      muted: false,
      currentQueueEntryId: "temp-1",
      currentSongId: null,
      queueLen: 1,
      mode: "sequential",
      currentTitle: "晴天.mp3",
      currentCanImport: true,
      queueRevision: 0,
    });
    render(
      <CollectionNavigationProvider openArtist={vi.fn()} openAlbum={vi.fn()}>
        <PlayerBar />
      </CollectionNavigationProvider>,
    );

    expect(screen.queryByRole("button", { name: /查看歌手/ })).toBeNull();
    // A temporary item keeps artist metadata as plain text, never a duration or album.
    expect(screen.getByTestId("now-playing-trigger")).toHaveTextContent("晴天.mp3");
    expect(document.querySelector(".player-track-artist-text")).toHaveTextContent("未知艺人");
    expect(document.querySelector(".player-track-sub")).not.toHaveTextContent("2:00");
  });

  it("keeps the plain subline when no navigation provider is installed", async () => {
    playerStore.publish({
      state: "playing",
      position: 30,
      duration: 120,
      volume: 1,
      muted: false,
      currentQueueEntryId: "entry-1",
      currentSongId: "song-abc",
      queueLen: 1,
      mode: "sequential",
      currentTitle: null,
      currentCanImport: false,
      queueRevision: 0,
    });
    // @ts-expect-error - the test hook installed by setup.ts
    globalThis.__echoTest.setInvoke("song_detail", {
      songId: "song-abc",
      relativePath: "a.mp3",
      title: "心房",
      artist: "陈婧霏",
      album: "猩红",
      artistKey: "陈婧霏",
      albumKey: "猩红",
      durationS: 120,
      playCount: 0,
      favorite: false,
      hasCover: false,
      availability: "available",
    });
    render(<PlayerBar />);

    // The artist still shows as text; it is just not a control.
    expect(await screen.findByText("陈婧霏")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /查看歌手/ })).toBeNull();
  });
});
