import { act, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { invalidateCovers } from "../../app/coverArt";
import type { ImmersiveBackgroundStyle } from "../../ipc/ipc-types.generated";
import {
  playerStore,
  type UiPlayerSnapshot,
  type UiQueueProjection,
} from "../../player/playerStore";
import { calculateThemeTokens, type CalculatedImmersivePalette } from "../../styles/themeTokens";
import {
  AppearanceContext,
  AppearanceProvider,
  resolveAppearance,
  resolveBuiltInTheme,
  useAppearance,
} from "../settings";
import type { AppearanceContextValue, BuiltInThemeDefinition } from "../settings";
import type { ArtworkPalette } from "./artworkPalette";
import { loadArtworkPalette } from "./artworkPalette";
import { ImmersivePlayer } from "./ImmersivePlayer";
import { PlayerBar } from "./PlayerBar";
import { QueuePanel } from "./QueuePanel";
import { clearArtworkTint } from "./useArtworkTint";

vi.mock("../../bridge", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../bridge")>();
  const call = vi.fn();
  return {
    ...actual,
    bridge: {
      ...actual.bridge,
      call,
      fireAndForget: (command: string, ...args: unknown[]) => {
        void call(command, ...args);
      },
    },
    assetUrl: (key: string, size = "list") => `cover://${key}?s=${size}`,
  };
});

vi.mock("./artworkPalette", () => ({ loadArtworkPalette: vi.fn() }));

import { bridge } from "../../bridge";

const call = vi.mocked(bridge.call);
const PLAYER_PROPERTIES = [
  "--player-background",
  "--player-glow",
  "--player-glow-2",
  "--player-tint",
  "--player-on",
  "--player-accent",
  "--player-accent-hover",
  "--player-accent-strong",
  "--player-accent-strong-hover",
  "--player-on-accent",
] as const;

function calculated(
  background: string,
  glow: string,
  glow2: string,
  tint: string,
  on: string,
  accent: string,
): CalculatedImmersivePalette {
  return {
    background,
    glow,
    glow2,
    tint,
    on,
    accents: {
      accent,
      accentHover: accent,
      accentStrong: accent,
      accentStrongHover: accent,
      onAccent: on === "#111111" ? "#ffffff" : "#111111",
    },
  };
}

const FIRST_COVER: ArtworkPalette = {
  light: calculated("#f0e2d8", "#e5cbbb", "#ead7cf", "#a33b31", "#221819", "#92362d"),
  dark: calculated("#211a24", "#362737", "#30202b", "#e18b76", "#f7eef2", "#eb9a86"),
};
const SECOND_COVER: ArtworkPalette = {
  light: calculated("#e1ebf4", "#c6dceb", "#d4e2ee", "#315e9b", "#151c27", "#315e9b"),
  dark: calculated("#141e2d", "#1e354d", "#1b2a42", "#83b6eb", "#eef6ff", "#83b6eb"),
};

let covers = true;
let activeThemeId: "echo-vinyl" | "echo-square" = "echo-vinyl";
let currentAppearance: AppearanceContextValue | null = null;

function CaptureAppearance() {
  currentAppearance = useAppearance();
  return null;
}

function makeSnapshot(overrides: Partial<UiPlayerSnapshot> = {}): UiPlayerSnapshot {
  return {
    state: "playing",
    position: 30,
    duration: 200,
    volume: 0.7,
    muted: false,
    currentQueueEntryId: "entry-1",
    currentSongId: "song-1",
    queueLen: 2,
    mode: "sequential",
    currentTitle: "First song",
    currentArtist: "Artist",
    currentCanImport: false,
    queueRevision: 1,
    ...overrides,
  };
}

function queueEntries(current: "entry-1" | "entry-2"): UiQueueProjection["entries"] {
  return [
    {
      entryId: "entry-1",
      songId: "song-1",
      title: "First song",
      isCurrent: current === "entry-1",
      failed: false,
      canImport: false,
      blocked: false,
      artist: "Artist",
      durationS: 200,
      coverKey: covers ? "cover-1" : null,
    },
    {
      entryId: "entry-2",
      songId: "song-2",
      title: "Second song",
      isCurrent: current === "entry-2",
      failed: false,
      canImport: false,
      blocked: false,
      artist: "Artist",
      durationS: 180,
      coverKey: covers ? "cover-2" : null,
    },
  ];
}

function publishSong(song: 1 | 2, revision = 1) {
  playerStore.publish(
    makeSnapshot({
      currentQueueEntryId: `entry-${song}`,
      currentSongId: `song-${song}`,
      currentTitle: song === 1 ? "First song" : "Second song",
      queueRevision: revision,
    }),
  );
  playerStore.publishQueue({
    revision,
    entries: queueEntries(song === 1 ? "entry-1" : "entry-2"),
  });
}

function tokenPalette(
  theme: BuiltInThemeDefinition,
  style: ImmersiveBackgroundStyle,
): CalculatedImmersivePalette {
  const tokens = calculateThemeTokens(theme, style);
  return {
    background: tokens["--player-background"],
    glow: tokens["--player-glow"],
    glow2: tokens["--player-glow-2"],
    tint: tokens["--player-tint"],
    on: tokens["--player-on"],
    accents: {
      accent: tokens["--player-accent"],
      accentHover: tokens["--player-accent-hover"],
      accentStrong: tokens["--player-accent-strong"],
      accentStrongHover: tokens["--player-accent-strong-hover"],
      onAccent: tokens["--player-on-accent"],
    },
  };
}

function expectedTokens(palette: CalculatedImmersivePalette): Readonly<Record<string, string>> {
  return {
    "--player-background": palette.background,
    "--player-glow": palette.glow,
    "--player-glow-2": palette.glow2,
    "--player-tint": palette.tint,
    "--player-on": palette.on,
    "--player-accent": palette.accents.accent,
    "--player-accent-hover": palette.accents.accentHover,
    "--player-accent-strong": palette.accents.accentStrong,
    "--player-accent-strong-hover": palette.accents.accentStrongHover,
    "--player-on-accent": palette.accents.onAccent,
  };
}

function expectSharedTokens(palette: CalculatedImmersivePalette): void {
  const tokens = expectedTokens(palette);
  for (const [property, value] of Object.entries(tokens)) {
    expect(document.body.style.getPropertyValue(property), `body ${property}`).toBe(value);
  }
  for (const testId of ["immersive", "playerbar", "queue-panel"]) {
    const element = screen.getByTestId(testId);
    expect(document.body.contains(element), `${testId} inherits from the shared body scope`).toBe(
      true,
    );
    for (const property of Object.keys(tokens)) {
      expect(element.style.getPropertyValue(property), `${testId} owns no local colour`).toBe("");
    }
  }
}

function customContext(
  theme: BuiltInThemeDefinition,
  style: ImmersiveBackgroundStyle,
): AppearanceContextValue {
  return {
    selection: { selectedThemeId: theme.id, immersiveBackgroundStyle: style },
    theme,
    selectedThemeId: theme.id,
    immersiveBackgroundStyle: style,
    selectTheme: async () => true,
    setImmersiveBackgroundStyle: async () => true,
  };
}

function renderHost(
  themeId: "echo-vinyl" | "echo-square" = "echo-vinyl",
  style: ImmersiveBackgroundStyle = "light",
  declaredTheme?: BuiltInThemeDefinition,
) {
  activeThemeId = themeId;
  playerStore.setImmersiveOpen(true);
  playerStore.setQueueOpen(true);
  publishSong(1);
  const theme = declaredTheme ?? resolveBuiltInTheme(themeId);
  document.documentElement.style.setProperty(
    "--workspace-background",
    theme.workspace.background.kind === "solid" ? theme.workspace.background.color : "#ffffff",
  );
  document.documentElement.style.setProperty("--bg", "var(--workspace-background)");
  const children = (
    <>
      <PlayerBar />
      <QueuePanel />
      <ImmersivePlayer />
      <CaptureAppearance />
    </>
  );
  if (declaredTheme) {
    return render(
      <AppearanceContext.Provider value={customContext(declaredTheme, style)}>
        {children}
      </AppearanceContext.Provider>,
    );
  }
  return render(
    <AppearanceProvider
      initialAppearance={resolveAppearance({
        selectedThemeId: themeId,
        immersiveBackgroundStyle: style,
      })}
    >
      {children}
    </AppearanceProvider>,
  );
}

beforeEach(() => {
  covers = true;
  activeThemeId = "echo-vinyl";
  currentAppearance = null;
  invalidateCovers();
  playerStore.setImmersiveOpen(false);
  playerStore.setQueueOpen(false);
  playerStore.setFocusOpen(false);
  playerStore.stateForRender().update((state) => ({
    ...state,
    queue: { revision: 0, entries: [] },
  }));
  vi.mocked(loadArtworkPalette).mockReset();
  call.mockImplementation((async (command: string, ...args: unknown[]) => {
    if (command === "song_detail") {
      const songId = (args[0] as { songId?: string })?.songId;
      return {
        songId,
        title: songId === "song-2" ? "Second song" : "First song",
        artist: "Artist",
        album: "Album",
        durationS: 200,
        favorite: false,
        hasCover: covers,
      };
    }
    if (command === "get_lyrics") {
      return { source: null, timed: false, lines: [], plainText: "", parseError: null };
    }
    if (command === "song_cover_keys") {
      return covers ? { "song-1": "cover-1", "song-2": "cover-2" } : {};
    }
    if (command === "set_immersive_background_style") {
      return {
        selectedThemeId: activeThemeId,
        immersiveBackgroundStyle: (args[0] as { style: ImmersiveBackgroundStyle }).style,
      };
    }
    return null;
  }) as never);
});

afterEach(() => {
  clearArtworkTint();
  document.body.classList.remove(
    "player-mode-open",
    "player-mode-entering",
    "player-mode-closing",
    "player-mode-light",
    "player-mode-dark",
    "lyrics-focus-open",
  );
  document.documentElement.removeAttribute("style");
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("shared immersive player background (task 6.3)", () => {
  it.each([
    ["echo-vinyl", "light"],
    ["echo-vinyl", "dark"],
    ["echo-square", "light"],
    ["echo-square", "dark"],
  ] as const)(
    "publishes safe no-cover tokens to all surfaces for %s × %s",
    async (themeId, style) => {
      covers = false;
      const theme = resolveBuiltInTheme(themeId);
      renderHost(themeId, style);
      expect(await screen.findByTestId("immersive")).toBeInTheDocument();

      expectSharedTokens(tokenPalette(theme, style));
      expect(document.body).toHaveClass(`player-mode-${style}`);
      expect(document.body).not.toHaveClass(`player-mode-${style === "light" ? "dark" : "light"}`);
      expect(document.body.dataset.artworkTint).toBe("none");
      expect(loadArtworkPalette).not.toHaveBeenCalled();
      expect(document.documentElement.style.getPropertyValue("--workspace-background")).toBe(
        "#ffffff",
      );
      expect(document.documentElement.style.getPropertyValue("--bg")).toBe(
        "var(--workspace-background)",
      );
    },
  );

  it("defaults to light and switches deep immediately without reloading artwork or playback", async () => {
    vi.mocked(loadArtworkPalette).mockResolvedValue(FIRST_COVER);
    renderHost();
    await waitFor(() => expect(document.body.dataset.artworkTint).toBe("cover"));
    expectSharedTokens(FIRST_COVER.light);
    expect(document.body).toHaveClass("player-mode-light");
    const surface = screen.getByTestId("immersive");
    const snapshot = playerStore.getSnapshot();
    const workspace = document.documentElement.style.getPropertyValue("--workspace-background");
    const background = document.documentElement.style.getPropertyValue("--bg");
    call.mockClear();

    const appearance = currentAppearance;
    if (!appearance) throw new Error("AppearanceProvider was not captured");
    act(() => {
      void appearance.setImmersiveBackgroundStyle("dark");
    });

    expectSharedTokens(FIRST_COVER.dark);
    expect(document.body).toHaveClass("player-mode-dark");
    expect(document.body).not.toHaveClass("player-mode-light");
    expect(loadArtworkPalette).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("immersive")).toBe(surface);
    expect(playerStore.getSnapshot()).toEqual(snapshot);
    expect(call).not.toHaveBeenCalledWith("player_control", expect.anything());
    expect(call).not.toHaveBeenCalledWith("queue_command", expect.anything());
    expect(document.documentElement.style.getPropertyValue("--workspace-background")).toBe(
      workspace,
    );
    expect(document.documentElement.style.getPropertyValue("--bg")).toBe(background);
  });

  it("uses the current dark theme fallback after a pixel-read failure", async () => {
    vi.mocked(loadArtworkPalette).mockResolvedValue(null);
    const theme = resolveBuiltInTheme("echo-square");
    renderHost("echo-square", "dark");
    await waitFor(() => expect(document.body.dataset.artworkTint).toBe("fallback"));

    expectSharedTokens(tokenPalette(theme, "dark"));
    expect(document.body).toHaveClass("player-mode-dark");
    expect(document.documentElement.style.getPropertyValue("--workspace-background")).toBe(
      "#ffffff",
    );
  });

  it("keeps all surfaces on the newest cover when an old request arrives late", async () => {
    let resolveFirst!: (value: ArtworkPalette) => void;
    let resolveSecond!: (value: ArtworkPalette) => void;
    vi.mocked(loadArtworkPalette)
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveFirst = resolve;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveSecond = resolve;
          }),
      );
    renderHost();
    const surface = await screen.findByTestId("immersive");
    await waitFor(() =>
      expect(loadArtworkPalette).toHaveBeenCalledWith("cover-1", "cover://cover-1?s=detail"),
    );
    const workspace = document.documentElement.style.getPropertyValue("--workspace-background");

    act(() => publishSong(2, 2));
    await waitFor(() =>
      expect(loadArtworkPalette).toHaveBeenCalledWith("cover-2", "cover://cover-2?s=detail"),
    );
    await act(async () => resolveSecond(SECOND_COVER));
    expectSharedTokens(SECOND_COVER.light);
    expect(screen.getByTestId("immersive")).toBe(surface);
    await waitFor(() =>
      expect(screen.getByTestId("immersive-song")).toHaveTextContent("Second song"),
    );

    await act(async () => resolveFirst(FIRST_COVER));
    expectSharedTokens(SECOND_COVER.light);
    expect(document.documentElement.style.getPropertyValue("--workspace-background")).toBe(
      workspace,
    );
  });

  it("uses fixed solid tokens in the real surfaces without constructing a pixel image", async () => {
    const image = vi.fn();
    vi.stubGlobal("Image", image);
    const base = resolveBuiltInTheme("echo-vinyl");
    const fixed: BuiltInThemeDefinition = {
      ...base,
      immersive: {
        ...base.immersive,
        background: {
          ...base.immersive.background,
          mode: "fixed",
          fixed: { kind: "solid", color: "#e8e2dc" },
        },
      },
    };
    renderHost("echo-vinyl", "light", fixed);
    expect(await screen.findByTestId("immersive")).toBeInTheDocument();

    expectSharedTokens(tokenPalette(fixed, "light"));
    expect(document.body.style.getPropertyValue("--player-background")).toBe("#e8e2dc");
    expect(document.body.dataset.artworkTint).toBe("none");
    expect(loadArtworkPalette).not.toHaveBeenCalled();
    expect(image).not.toHaveBeenCalled();
  });

  it("keeps colours through the exit and removes every body-derived value last", async () => {
    vi.mocked(loadArtworkPalette).mockResolvedValue(FIRST_COVER);
    renderHost();
    await waitFor(() => expect(document.body.dataset.artworkTint).toBe("cover"));
    const workspace = document.documentElement.style.getPropertyValue("--workspace-background");

    act(() => playerStore.setImmersiveOpen(false));
    expect(screen.getByTestId("immersive")).toHaveAttribute("data-phase", "closing");
    expect(document.body).toHaveClass("player-mode-open", "player-mode-light");
    expectSharedTokens(FIRST_COVER.light);

    await waitFor(() => expect(screen.queryByTestId("immersive")).not.toBeInTheDocument());
    expect(document.body).not.toHaveClass(
      "player-mode-open",
      "player-mode-light",
      "player-mode-dark",
    );
    expect(document.body.dataset.artworkTint).toBeUndefined();
    for (const property of PLAYER_PROPERTIES) {
      expect(document.body.style.getPropertyValue(property)).toBe("");
    }
    expect(document.documentElement.style.getPropertyValue("--workspace-background")).toBe(
      workspace,
    );
    expect(document.documentElement.style.getPropertyValue("--bg")).toBe(
      "var(--workspace-background)",
    );
  });
});
