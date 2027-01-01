import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { playerStore, type UiPlayerSnapshot } from "../../player/playerStore";
import { AppearanceProvider, useAppearance } from "../settings";
import { ImmersivePlayer } from "./ImmersivePlayer";

vi.mock("../../bridge", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../bridge")>();
  return {
    ...actual,
    bridge: { ...actual.bridge, call: vi.fn() },
  };
});

import { bridge } from "../../bridge";

const call = vi.mocked(bridge.call);
const originalRect = HTMLElement.prototype.getBoundingClientRect;
const originalComputedStyle = window.getComputedStyle;

let frames: Map<number, FrameRequestCallback>;
let nextFrame = 0;

class StubObserver {
  readonly observe = vi.fn();
  readonly disconnect = vi.fn(() => {
    this.disconnected = true;
  });
  disconnected = false;

  constructor(readonly callback: ResizeObserverCallback) {
    observers.push(this);
  }
}

let observers: StubObserver[] = [];

function rect(top: number, height: number, width = 400): DOMRect {
  return {
    top,
    bottom: top + height,
    left: 0,
    right: width,
    width,
    height,
    x: 0,
    y: top,
    toJSON: () => ({}),
  } as DOMRect;
}

function flushFrame() {
  const pending = [...frames.values()];
  frames.clear();
  act(() => {
    for (const callback of pending) callback(performance.now());
  });
}

function snapshot(state: UiPlayerSnapshot["state"] = "playing"): UiPlayerSnapshot {
  return {
    state,
    position: 65,
    duration: 240,
    volume: 1,
    muted: false,
    currentQueueEntryId: "entry-1",
    currentSongId: "song-1",
    queueLen: 3,
    mode: "sequential",
    currentTitle: "Geometry song",
    currentCanImport: false,
    queueRevision: 7,
  };
}

function AppearanceActions() {
  const { selectTheme, setImmersiveBackgroundStyle } = useAppearance();
  return (
    <>
      <button type="button" onClick={() => void selectTheme("echo-square")}>
        使用方寸律动
      </button>
      <button type="button" onClick={() => void setImmersiveBackgroundStyle("dark")}>
        使用深邃背景
      </button>
    </>
  );
}

beforeEach(() => {
  frames = new Map();
  observers = [];
  nextFrame = 0;
  playerStore.setImmersiveOpen(false);
  playerStore.setFocusOpen(false);
  document.body.className = "";

  call.mockReset();
  call.mockImplementation((async (command: string, args: Record<string, unknown>) => {
    if (command === "song_detail") {
      return { songId: "song-1", title: "Geometry song", hasCover: false };
    }
    if (command === "get_lyrics") {
      return {
        source: "embedded",
        timed: true,
        plainText: "",
        parseError: null,
        lines: Array.from({ length: 24 }, (_, index) => ({
          seconds: index * 10,
          text: `第 ${index + 1} 行`,
        })),
      };
    }
    if (command === "song_cover_keys") return {};
    if (command === "set_appearance_theme") {
      return { selectedThemeId: args.themeId, immersiveBackgroundStyle: "light" };
    }
    if (command === "set_immersive_background_style") {
      return { selectedThemeId: "echo-square", immersiveBackgroundStyle: args.style };
    }
    return undefined;
  }) as never);

  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
    nextFrame += 1;
    frames.set(nextFrame, callback);
    return nextFrame;
  });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => frames.delete(id));
  vi.stubGlobal("ResizeObserver", StubObserver);
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: query.includes("prefers-reduced-motion") || query.includes("min-width: 981px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  }));
  vi.stubGlobal("getComputedStyle", (element: Element) =>
    element.classList.contains("lyrics")
      ? ({ paddingTop: "0px", paddingBottom: "0px" } as CSSStyleDeclaration)
      : originalComputedStyle.call(window, element),
  );

  HTMLElement.prototype.getBoundingClientRect = function (this: HTMLElement) {
    const viewport = document.querySelector<HTMLElement>(".lyrics");
    const margin = Number.parseFloat(viewport?.style.marginTop ?? "") || 0;
    const scroll = viewport?.scrollTop ?? 0;
    if (this.classList.contains("artwork-stage")) {
      return this.dataset.artworkKind === "square" ? rect(250, 300, 300) : rect(150, 400);
    }
    if (this.classList.contains("now-playing-info")) return rect(100, 100);
    if (this.classList.contains("lyrics")) return rect(100 + margin, 500, 500);
    if (this.classList.contains("now-playing-popover")) return rect(0, 800, 1280);
    if (this.classList.contains("lyrics-track")) return rect(100 + margin, 2400, 500);
    if (this.classList.contains("lyric-line")) {
      const index = Number(this.dataset.lineIdx);
      if (Number.isFinite(index)) return rect(100 + margin + index * 100 - scroll, 24, 500);
    }
    return rect(0, 0);
  };
});

afterEach(() => {
  act(() => {
    playerStore.setImmersiveOpen(false);
    playerStore.setFocusOpen(false);
  });
  document.body.className = "";
  document.documentElement.removeAttribute("style");
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  HTMLElement.prototype.getBoundingClientRect = originalRect;
});

describe("ImmersivePlayer appearance geometry", () => {
  it("re-measures through the real Provider on a theme switch, but not on playback or colour changes", async () => {
    act(() => {
      playerStore.publish(snapshot());
      playerStore.setImmersiveOpen(true);
    });
    render(
      <AppearanceProvider>
        <AppearanceActions />
        <ImmersivePlayer />
      </AppearanceProvider>,
    );

    await screen.findByTestId("lyrics-list");
    await waitFor(() =>
      expect(document.querySelector('[data-line-idx="6"]')).toHaveClass("is-current"),
    );
    const viewport = screen.getByTestId("lyrics");
    Object.defineProperty(viewport, "clientHeight", { configurable: true, value: 500 });
    flushFrame();
    flushFrame();
    flushFrame();
    await act(async () => {});
    flushFrame();

    expect(viewport.style.marginTop).toBe("120px");
    expect(viewport.scrollTop).toBe(482);
    expect(observers.filter((observer) => !observer.disconnected)).toHaveLength(2);
    const surface = screen.getByTestId("immersive");
    const before = playerStore.getSnapshot();

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "使用方寸律动" }));
    });
    expect(screen.getByTestId("now-playing-cover")).toHaveAttribute("data-artwork-kind", "square");
    flushFrame();
    flushFrame();
    await act(async () => {});
    flushFrame();

    expect(screen.getByTestId("immersive")).toBe(surface);
    expect(viewport.style.marginTop).toBe("120px");
    expect(viewport.scrollTop).toBe(432);
    expect(observers.filter((observer) => !observer.disconnected)).toHaveLength(2);
    expect(observers.some((observer) => observer.disconnected)).toBe(true);
    expect(playerStore.getSnapshot()).toEqual(before);
    const observerCount = observers.length;

    act(() => playerStore.publish(snapshot("paused")));
    expect(screen.getByTestId("square-cover").style.transform).toBe("scale(0.82)");
    expect(observers).toHaveLength(observerCount);
    expect(frames.size).toBe(0);
    expect(viewport.scrollTop).toBe(432);

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "使用深邃背景" }));
    });
    expect(document.documentElement.dataset.immersiveBackgroundStyle).toBe("dark");
    expect(observers).toHaveLength(observerCount);
    expect(frames.size).toBe(0);
    expect(viewport.scrollTop).toBe(432);
    expect(playerStore.getSnapshot().currentQueueEntryId).toBe("entry-1");
    expect(playerStore.getSnapshot().currentSongId).toBe("song-1");
    expect(call).not.toHaveBeenCalledWith("player_control", expect.anything());
    expect(call).not.toHaveBeenCalledWith("queue_command", expect.anything());
  });
});
