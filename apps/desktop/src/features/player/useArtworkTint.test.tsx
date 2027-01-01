import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { CalculatedImmersivePalette } from "../../styles/themeTokens";
import { loadArtworkPalette, type ArtworkPalette } from "./artworkPalette";
import { clearArtworkTint, useArtworkTint } from "./useArtworkTint";

vi.mock("./artworkPalette", () => ({ loadArtworkPalette: vi.fn() }));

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

function expectPublishedLight(expected: CalculatedImmersivePalette): void {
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

afterEach(() => {
  clearArtworkTint();
  vi.clearAllMocks();
  vi.useRealTimers();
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
    });
    rerender({ key: "b" });
    await act(async () => {});
    expect(result.current).toStrictEqual(palette);
    expectPublishedLight(palette.light);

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
      dark: variant(
        "#101010",
        "#202020",
        "#303030",
        "#404040",
        "#505050",
        "#606060",
        "#707070",
        "#808080",
        "#909090",
        "#ffffff",
      ),
    };
    await act(async () => first(stale));
    expect(result.current).toStrictEqual(palette);
    expectPublishedLight(palette.light);
  });

  it("keeps color across track remounts, then falls back if metadata never arrives", async () => {
    vi.useFakeTimers();
    vi.mocked(loadArtworkPalette).mockResolvedValue(palette);
    const { unmount } = renderHook(() => useArtworkTint("a", "a", false));
    await act(async () => {});
    unmount();
    renderHook(() => useArtworkTint(null, null, true));
    expect(document.body.style.getPropertyValue("--player-tint")).toBe(palette.light.tint);
    expect(document.body.style.getPropertyValue("--player-glow-2")).toBe(palette.light.glow2);
    act(() => vi.advanceTimersByTime(3000));
    expect(document.body.style.getPropertyValue("--player-tint")).toBe("");
    expect(document.body.style.getPropertyValue("--player-glow-2")).toBe("");
    // A cover that never resolved is not "this song has no artwork".
    expect(document.body.dataset.artworkTint).toBe("fallback");
  });

  it("clears stale artwork for missing and failed covers", async () => {
    document.body.style.setProperty("--player-tint", "red");
    const { rerender, result } = renderHook(
      ({ key }: { key: string | null }) => useArtworkTint(key, key, false),
      { initialProps: { key: null as string | null } },
    );
    expect(result.current).toBeNull();
    expect(document.body.style.getPropertyValue("--player-tint")).toBe("");
    expect(document.body.dataset.artworkTint).toBe("none");
    document.body.style.setProperty("--player-tint", "red");
    document.body.style.setProperty("--player-glow-2", "red");
    document.body.style.setProperty("--player-accent", "red");
    vi.mocked(loadArtworkPalette).mockResolvedValue(null);
    rerender({ key: "failed" });
    await act(async () => {});
    expect(result.current).toBeNull();
    expect(document.body.style.getPropertyValue("--player-tint")).toBe("");
    expect(document.body.style.getPropertyValue("--player-glow-2")).toBe("");
    expect(document.body.style.getPropertyValue("--player-accent")).toBe("");
    expect(document.body.dataset.artworkTint).toBe("fallback");
  });

  /**
   * The three outcomes paint identically (`artwork.css` falls back to
   * `var(--accent)`), so nothing in the rendered page can tell a working
   * extraction from a silently broken one — this attribute is the only
   * difference, and the browser suite asserts on it.
   */
  it("distinguishes a read cover from a song without one, and forgets both on close", async () => {
    vi.mocked(loadArtworkPalette).mockResolvedValue(palette);
    const { unmount, result } = renderHook(() => useArtworkTint("a", "a", false));
    await act(async () => {});
    expect(document.body.dataset.artworkTint).toBe("cover");
    expect(result.current).toStrictEqual(palette);
    expectPublishedLight(palette.light);
    // The current host is light, so its readable ink is published instead of
    // the theme's fixed white `--accent-on`; the dark variant remains available.
    expect(document.body.style.getPropertyValue("--player-on")).toBe("#333333");
    expect(result.current?.dark).toStrictEqual(palette.dark);

    // Leaving the immersive surface: no tint and no outcome to report.
    unmount();
    clearArtworkTint();
    expect(document.body.dataset.artworkTint).toBeUndefined();
    expect(document.body.style.getPropertyValue("--player-background")).toBe("");
    expect(document.body.style.getPropertyValue("--player-glow-2")).toBe("");
    expect(document.body.style.getPropertyValue("--player-on")).toBe("");
  });
});
