import { act, renderHook } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { calculateThemeTokens, type CalculatedImmersivePalette } from "../../styles/themeTokens";
import {
  AppearanceContext,
  AppearanceProvider,
  resolveBuiltInTheme,
  useAppearance,
} from "../settings";
import type { AppearanceContextValue, BuiltInThemeDefinition } from "../settings";
import type { ImmersiveBackgroundStyle } from "../../ipc/ipc-types.generated";
import { loadArtworkPalette, type ArtworkPalette } from "./artworkPalette";
import { clearArtworkTint, useArtworkTint } from "./useArtworkTint";

vi.mock("./artworkPalette", () => ({ loadArtworkPalette: vi.fn() }));

const mocks = (
  globalThis as unknown as {
    __echoTest: { setInvoke(command: string, value: unknown): void };
  }
).__echoTest;

function variant(
  tint: string,
  background: string,
  glow: string,
  glow2: string,
  on: string,
  accent: string,
  accentHover: string,
  accentStrong: string,
  accentStrongHover: string,
  onAccent: string,
): CalculatedImmersivePalette {
  return {
    tint,
    background,
    glow,
    glow2,
    on,
    accents: { accent, accentHover, accentStrong, accentStrongHover, onAccent },
  };
}

const palette: ArtworkPalette = {
  light: variant(
    "#aaaaaa",
    "#111111",
    "#222222",
    "#242424",
    "#333333",
    "#444444",
    "#454545",
    "#464646",
    "#474747",
    "#ffffff",
  ),
  dark: variant(
    "#bbbbbb",
    "#555555",
    "#666666",
    "#676767",
    "#eeeeee",
    "#777777",
    "#787878",
    "#797979",
    "#7a7a7a",
    "#000000",
  ),
};

function expectPublished(expected: CalculatedImmersivePalette): void {
  const tokens = {
    "--player-tint": expected.tint,
    "--player-background": expected.background,
    "--player-glow": expected.glow,
    "--player-glow-2": expected.glow2,
    "--player-on": expected.on,
    "--player-accent": expected.accents.accent,
    "--player-accent-hover": expected.accents.accentHover,
    "--player-accent-strong": expected.accents.accentStrong,
    "--player-accent-strong-hover": expected.accents.accentStrongHover,
    "--player-on-accent": expected.accents.onAccent,
  };
  for (const [property, value] of Object.entries(tokens)) {
    expect(document.body.style.getPropertyValue(property), property).toBe(value);
  }
}

function themePalette(
  theme: BuiltInThemeDefinition = resolveBuiltInTheme("echo-vinyl"),
  style: ImmersiveBackgroundStyle = "light",
): CalculatedImmersivePalette {
  const tokens = calculateThemeTokens(theme, style);
  return variant(
    tokens["--player-tint"],
    tokens["--player-background"],
    tokens["--player-glow"],
    tokens["--player-glow-2"],
    tokens["--player-on"],
    tokens["--player-accent"],
    tokens["--player-accent-hover"],
    tokens["--player-accent-strong"],
    tokens["--player-accent-strong-hover"],
    tokens["--player-on-accent"],
  );
}

function Provider({ children }: { readonly children: ReactNode }) {
  return <AppearanceProvider>{children}</AppearanceProvider>;
}

function contextValue(
  theme: BuiltInThemeDefinition,
  immersiveBackgroundStyle: ImmersiveBackgroundStyle = "light",
): AppearanceContextValue {
  return {
    selection: { selectedThemeId: theme.id, immersiveBackgroundStyle },
    theme,
    selectedThemeId: theme.id,
    immersiveBackgroundStyle,
    selectTheme: async () => true,
    setImmersiveBackgroundStyle: async () => true,
  };
}

function controlledAppearance(
  theme: BuiltInThemeDefinition,
  style: ImmersiveBackgroundStyle = "light",
) {
  let current = contextValue(theme, style);
  return {
    wrapper({ children }: { readonly children: ReactNode }) {
      return <AppearanceContext.Provider value={current}>{children}</AppearanceContext.Provider>;
    },
    setTheme(next: BuiltInThemeDefinition) {
      current = contextValue(next, current.immersiveBackgroundStyle);
    },
    setStyle(next: ImmersiveBackgroundStyle) {
      current = contextValue(current.theme, next);
    },
  };
}

function withBackgroundMode(
  theme: BuiltInThemeDefinition,
  mode: BuiltInThemeDefinition["immersive"]["background"]["mode"],
  fixed: BuiltInThemeDefinition["immersive"]["background"]["fixed"] = theme.immersive.background
    .fixed,
): BuiltInThemeDefinition {
  return {
    ...theme,
    immersive: {
      ...theme.immersive,
      background: { ...theme.immersive.background, mode, fixed },
    },
  };
}

afterEach(() => {
  clearArtworkTint();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  document.documentElement.removeAttribute("style");
});

describe("immersive artwork tint", () => {
  it("ignores every late old-cover token and preserves both new variants", async () => {
    let first!: (p: ArtworkPalette) => void;
    vi.mocked(loadArtworkPalette)
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            first = resolve;
          }),
      )
      .mockResolvedValueOnce(palette);
    const { rerender, result } = renderHook(({ key }) => useArtworkTint(key, key, false), {
      initialProps: { key: "a" },
      wrapper: Provider,
    });
    rerender({ key: "b" });
    await act(async () => {});
    expect(result.current).toStrictEqual(palette);
    expectPublished(palette.light);

    const stale: ArtworkPalette = {
      light: variant(
        "#ffffff",
        "#fafafa",
        "#f9f9f9",
        "#f8f8f8",
        "#010101",
        "#020202",
        "#030303",
        "#040404",
        "#050505",
        "#000000",
      ),
      dark: palette.dark,
    };
    await act(async () => first(stale));
    expect(result.current).toStrictEqual(palette);
    expectPublished(palette.light);
  });

  it("keeps color across track remounts, then publishes a safe fallback on timeout", async () => {
    vi.useFakeTimers();
    vi.mocked(loadArtworkPalette).mockResolvedValue(palette);
    const first = renderHook(() => useArtworkTint("a", "a", false), { wrapper: Provider });
    await act(async () => {});
    first.unmount();
    renderHook(() => useArtworkTint(null, null, true), { wrapper: Provider });
    expectPublished(palette.light);
    act(() => vi.advanceTimersByTime(3000));
    expectPublished(themePalette());
    expect(document.body.dataset.artworkTint).toBe("fallback");
  });

  it("publishes current-theme safe tokens for missing and failed covers", async () => {
    document.body.style.setProperty("--player-tint", "red");
    const { rerender, result } = renderHook(
      ({ key }: { key: string | null }) => useArtworkTint(key, key, false),
      { initialProps: { key: null as string | null }, wrapper: Provider },
    );
    expect(result.current).toBeNull();
    expectPublished(themePalette());
    expect(document.body.dataset.artworkTint).toBe("none");

    document.body.style.setProperty("--player-tint", "red");
    vi.mocked(loadArtworkPalette).mockResolvedValue(null);
    rerender({ key: "failed" });
    await act(async () => {});
    expect(result.current).toBeNull();
    expectPublished(themePalette());
    expect(document.body.dataset.artworkTint).toBe("fallback");
  });

  it("distinguishes outcomes and clears only body-derived values on close", async () => {
    document.documentElement.style.setProperty("--workspace-background", "#ffffff");
    document.documentElement.style.setProperty("--bg", "var(--workspace-background)");
    vi.mocked(loadArtworkPalette).mockResolvedValue(palette);
    const { unmount, result } = renderHook(() => useArtworkTint("a", "a", false), {
      wrapper: Provider,
    });
    await act(async () => {});
    expect(document.body.dataset.artworkTint).toBe("cover");
    expect(result.current).toStrictEqual(palette);
    expectPublished(palette.light);
    expect(result.current?.dark).toStrictEqual(palette.dark);

    unmount();
    clearArtworkTint();
    expect(document.body.dataset.artworkTint).toBeUndefined();
    expect(document.body.style.getPropertyValue("--player-background")).toBe("");
    expect(document.body.style.getPropertyValue("--player-glow-2")).toBe("");
    expect(document.documentElement.style.getPropertyValue("--workspace-background")).toBe(
      "#ffffff",
    );
    expect(document.documentElement.style.getPropertyValue("--bg")).toBe(
      "var(--workspace-background)",
    );
  });

  it("switches between both loaded variants immediately without reading the cover again", async () => {
    let savedStyle: ImmersiveBackgroundStyle = "dark";
    mocks.setInvoke("set_immersive_background_style", () => ({
      selectedThemeId: "echo-vinyl",
      immersiveBackgroundStyle: savedStyle,
    }));
    vi.mocked(loadArtworkPalette).mockResolvedValue(palette);
    const { result } = renderHook(
      () => ({ palettes: useArtworkTint("a", "a", false), appearance: useAppearance() }),
      { wrapper: Provider },
    );
    await act(async () => {});
    expectPublished(palette.light);
    expect(result.current.appearance.immersiveBackgroundStyle).toBe("light");

    await act(async () => {
      await result.current.appearance.setImmersiveBackgroundStyle("dark");
    });
    expectPublished(palette.dark);
    expect(loadArtworkPalette).toHaveBeenCalledTimes(1);

    savedStyle = "light";
    await act(async () => {
      await result.current.appearance.setImmersiveBackgroundStyle("light");
    });
    expectPublished(palette.light);
    expect(loadArtworkPalette).toHaveBeenCalledTimes(1);
  });

  it("keeps artworkDark declarative and lets the independent preference select the loaded variant", async () => {
    vi.mocked(loadArtworkPalette).mockResolvedValue(palette);
    const theme = withBackgroundMode(resolveBuiltInTheme("echo-vinyl"), "artworkDark");
    const appearance = controlledAppearance(theme, "dark");
    const { rerender } = renderHook(() => useArtworkTint("a", "a", false), {
      wrapper: appearance.wrapper,
    });
    await act(async () => {});
    expectPublished(palette.dark);

    appearance.setStyle("light");
    rerender();
    expectPublished(palette.light);
    expect(loadArtworkPalette).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["solid", { kind: "solid", color: "#243247" } as const],
    ["gradient", { kind: "gradient", css: "linear-gradient(red, blue)" } as const],
  ])(
    "publishes safe fixed %s tokens without creating an image or reading pixels",
    (_kind, fixed) => {
      const image = vi.fn();
      vi.stubGlobal("Image", image);
      const theme = withBackgroundMode(resolveBuiltInTheme("echo-square"), "fixed", fixed);
      const appearance = controlledAppearance(theme);
      const { result } = renderHook(() => useArtworkTint("cover", "cover://cover", false), {
        wrapper: appearance.wrapper,
      });

      expect(result.current).toBeNull();
      expect(loadArtworkPalette).not.toHaveBeenCalled();
      expect(image).not.toHaveBeenCalled();
      expectPublished(themePalette(theme));
      expect(document.body.dataset.artworkTint).toBe("none");
      expect(document.body.style.getPropertyValue("--player-background")).not.toContain("gradient");
    },
  );

  it("cancels an artwork request when fixed mode takes over", async () => {
    let resolveArtwork!: (value: ArtworkPalette) => void;
    vi.mocked(loadArtworkPalette).mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveArtwork = resolve;
        }),
    );
    const base = resolveBuiltInTheme("echo-vinyl");
    const fixed = withBackgroundMode(base, "fixed", { kind: "solid", color: "#101820" });
    const appearance = controlledAppearance(base);
    const { rerender, result } = renderHook(() => useArtworkTint("a", "a", false), {
      wrapper: appearance.wrapper,
    });
    expect(loadArtworkPalette).toHaveBeenCalledTimes(1);

    appearance.setTheme(fixed);
    rerender();
    expect(result.current).toBeNull();
    expectPublished(themePalette(fixed));
    await act(async () => resolveArtwork(palette));
    expectPublished(themePalette(fixed));
    expect(document.body.dataset.artworkTint).toBe("none");
  });
});
