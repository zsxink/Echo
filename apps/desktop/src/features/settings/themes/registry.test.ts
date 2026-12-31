import { describe, expect, it } from "vitest";

import {
  BUILT_IN_THEMES,
  BUILT_IN_THEME_IDS,
  BUILT_IN_THEME_LIST,
  DEFAULT_THEME,
  DEFAULT_THEME_ID,
  isBuiltInThemeId,
  resolveBuiltInTheme,
} from "./index";

const REQUIRED_DEFINITION_PATHS = [
  "id",
  "name",
  "workspace.scheme",
  "workspace.colors.background",
  "workspace.colors.surface",
  "workspace.colors.sidebar",
  "workspace.colors.foreground",
  "workspace.colors.muted",
  "workspace.colors.accent",
  "workspace.colors.border",
  "workspace.background",
  "workspace.material.sidebarAccentMixPercent",
  "workspace.material.overlays.menu",
  "workspace.material.overlays.panel",
  "workspace.material.overlays.scrim",
  "workspace.material.overlays.toast",
  "workspace.material.overlays.toastForeground",
  "workspace.material.blurPx.menu",
  "workspace.material.blurPx.panel",
  "workspace.material.blurPx.playerBar",
  "workspace.material.blurPx.modal",
  "workspace.material.shadows.menu",
  "workspace.material.shadows.modal",
  "workspace.material.shadows.control",
  "immersive.background.mode",
  "immersive.background.fixed",
  "immersive.background.fallbackPalettes.light.background",
  "immersive.background.fallbackPalettes.light.glow",
  "immersive.background.fallbackPalettes.light.glow2",
  "immersive.background.fallbackPalettes.light.tint",
  "immersive.background.fallbackPalettes.light.on",
  "immersive.background.fallbackPalettes.dark.background",
  "immersive.background.fallbackPalettes.dark.glow",
  "immersive.background.fallbackPalettes.dark.glow2",
  "immersive.background.fallbackPalettes.dark.tint",
  "immersive.background.fallbackPalettes.dark.on",
  "immersive.artwork.kind",
  "immersive.artwork.size",
  "immersive.artwork.cornerRadiusPx",
  "immersive.artwork.playbackScale.playing",
  "immersive.artwork.playbackScale.paused",
  "immersive.artwork.playbackScale.stopped",
  "immersive.artwork.playbackScale.idle",
  "immersive.artwork.scaleTransition.property",
  "immersive.artwork.scaleTransition.durationMs",
  "immersive.artwork.scaleTransition.easing",
  "immersive.artwork.scaleTransition.reducedMotionDurationMs",
  "immersive.transition.enterDurationMs",
  "immersive.transition.exitDurationMs",
  "immersive.transition.reducedMotionDurationMs",
  "immersive.transition.easing",
  "lyrics.fontSizePx",
  "lyrics.lineHeight",
  "lyrics.alignment",
  "lyrics.currentStyle",
  "lyrics.fontWeight",
  "lyrics.currentFontSizePx",
  "lyrics.currentFontWeight",
  "lyrics.compact.maxWidthPx",
  "lyrics.compact.fontSizePx",
  "lyrics.compact.currentFontSizePx",
  "lyrics.focus.fontSizePx",
  "lyrics.focus.currentFontSizePx",
  "lyrics.distanceFade",
  "lyrics.distanceOpacityPercent.light",
  "lyrics.distanceOpacityPercent.dark",
  "lyrics.hoverOpacityPercent",
  "lyrics.edgeFade",
  "lyrics.edgeMaskStopsPercent.light",
  "lyrics.edgeMaskStopsPercent.dark",
  "lyrics.fill",
  "lyrics.motion.styleTransitionMs",
  "lyrics.motion.fillTransitionMs",
  "lyrics.motion.fillEasing",
  "lyrics.motion.reducedMotion.transitionMs",
  "lyrics.motion.reducedMotion.preserveFillProgress",
  "lyrics.motion.reducedMotion.preserveCurrentLineAlignment",
  "lyrics.motion.reducedMotion.smoothScroll",
] as const;

function readPath(root: unknown, path: string): unknown {
  return path.split(".").reduce<unknown>((value, key) => {
    if (typeof value !== "object" || value === null || !(key in value)) return undefined;
    return Reflect.get(value, key);
  }, root);
}

function expectDeepFrozen(value: unknown): void {
  if (typeof value !== "object" || value === null) return;
  expect(Object.isFrozen(value)).toBe(true);
  for (const nested of Object.values(value)) expectDeepFrozen(nested);
}

describe("built-in theme registry", () => {
  it("exposes exactly the two stable IDs in a deterministic order", () => {
    expect(BUILT_IN_THEME_IDS).toEqual(["echo-vinyl", "echo-square"]);
    expect(Object.keys(BUILT_IN_THEMES)).toEqual(BUILT_IN_THEME_IDS);
    expect(BUILT_IN_THEME_LIST.map((theme) => theme.id)).toEqual(BUILT_IN_THEME_IDS);
    expect(DEFAULT_THEME_ID).toBe("echo-vinyl");
    expect(DEFAULT_THEME).toBe(BUILT_IN_THEMES[DEFAULT_THEME_ID]);
  });

  it("resolves each ID to its complete stable definition", () => {
    for (const id of BUILT_IN_THEME_IDS) {
      const resolved = resolveBuiltInTheme(id);
      expect(resolved).toBe(BUILT_IN_THEMES[id]);
      expect(resolveBuiltInTheme(id)).toBe(resolved);
      expect(resolved.id).toBe(id);
      expect(isBuiltInThemeId(id)).toBe(true);
    }
    expect(BUILT_IN_THEMES["echo-vinyl"].name).toBe("黑胶沉浸");
    expect(BUILT_IN_THEMES["echo-square"].name).toBe("方寸律动");
  });

  it.each([
    undefined,
    null,
    "",
    "ECHO-VINYL",
    "echo-vinyl ",
    "echo-square ",
    "__proto__",
    "constructor",
    "toString",
    0,
    42,
    false,
    {},
    [],
  ])("falls back to the default object for invalid ID %j", (candidate) => {
    expect(isBuiltInThemeId(candidate)).toBe(false);
    expect(resolveBuiltInTheme(candidate)).toBe(DEFAULT_THEME);
    expect(resolveBuiltInTheme(candidate)).toBe(resolveBuiltInTheme(candidate));
  });

  it.each(["coral", "cobalt", "turquoise"])(
    "migrates legacy theme ID %s to the vinyl definition",
    (legacyThemeId) => {
      expect(isBuiltInThemeId(legacyThemeId)).toBe(false);
      expect(resolveBuiltInTheme(legacyThemeId)).toBe(DEFAULT_THEME);
    },
  );

  it("uses stable IDs rather than display names for resolution", () => {
    expect(resolveBuiltInTheme("方寸律动")).toBe(DEFAULT_THEME);
    expect(resolveBuiltInTheme("黑胶沉浸")).toBe(DEFAULT_THEME);
    expect(resolveBuiltInTheme("echo-square").name).toBe("方寸律动");
  });

  it("deeply freezes definitions and ignores attempted mutation", () => {
    for (const theme of BUILT_IN_THEME_LIST) expectDeepFrozen(theme);
    expectDeepFrozen(BUILT_IN_THEMES);
    expectDeepFrozen(BUILT_IN_THEME_IDS);

    const theme = resolveBuiltInTheme("echo-square");
    expect(Reflect.set(theme.lyrics, "fontSizePx", 99)).toBe(false);
    expect(Reflect.set(theme.lyrics.distanceOpacityPercent.light, 0, 1)).toBe(false);
    expect(Reflect.set(BUILT_IN_THEMES, "echo-square", DEFAULT_THEME)).toBe(false);
    expect(theme.lyrics.fontSizePx).toBe(18.5);
    expect(theme.lyrics.distanceOpacityPercent.light[0]).toBe(68);
    expect(BUILT_IN_THEMES["echo-square"]).toBe(theme);
  });
});

describe("built-in theme declarations", () => {
  it.each(BUILT_IN_THEME_LIST.map((theme) => [theme.id, theme] as const))(
    "contains every declared field for %s",
    (_id, theme) => {
      for (const path of REQUIRED_DEFINITION_PATHS) {
        expect(readPath(theme, path), path).not.toBeUndefined();
      }
    },
  );

  it("shares the light workspace, materials, immersive background and lyrics", () => {
    const vinyl = resolveBuiltInTheme("echo-vinyl");
    const square = resolveBuiltInTheme("echo-square");

    expect(square.workspace).toBe(vinyl.workspace);
    expect(square.immersive.background).toBe(vinyl.immersive.background);
    expect(square.immersive.transition).toBe(vinyl.immersive.transition);
    expect(square.lyrics).toBe(vinyl.lyrics);
    expect(vinyl.workspace.scheme).toBe("light");
    expect(vinyl.workspace.background).toEqual({ kind: "solid", color: "#ffffff" });
    expect(vinyl.workspace.material.sidebarAccentMixPercent).toBe(1.2);
    expect(vinyl.workspace.material.blurPx).toEqual({
      menu: 20,
      panel: 28,
      playerBar: 24,
      modal: 10,
    });
  });

  it("uses artworkLight and provides fixed and light/dark safe fallback data", () => {
    for (const theme of BUILT_IN_THEME_LIST) {
      const background = theme.immersive.background;
      expect(background.mode).toBe("artworkLight");
      expect(background.fixed).toEqual({ kind: "solid", color: "#f7f4f2" });
      expect(background.fallbackPalettes.light.background).toBe("#f7f4f2");
      expect(background.fallbackPalettes.light.on).toBe("#2e2024");
      expect(background.fallbackPalettes.dark.background).toBe("#1b171b");
      expect(background.fallbackPalettes.dark.on).toBe("#f6f0f2");
    }
  });

  it("derives the vinyl cover diameter from its ring inset and preserves its motion exception", () => {
    const artwork = resolveBuiltInTheme("echo-vinyl").immersive.artwork;
    expect(artwork.kind).toBe("vinyl");
    if (artwork.kind !== "vinyl") throw new Error("expected vinyl artwork");

    expect(artwork.size).toBe("medium");
    expect(artwork.vinyl.geometry.ringInsetPercent).toBe(22);
    expect(artwork.vinyl.geometry.coverDiameterPercent).toBe(56);
    expect(artwork.vinyl.geometry.coverDiameterPercent).toBe(
      100 - artwork.vinyl.geometry.ringInsetPercent * 2,
    );
    expect(artwork.vinyl.geometry.tonearmTopPercent).toBe(-21);
    expect(Object.values(artwork.vinyl.details).every(Boolean)).toBe(true);
    expect(artwork.vinyl.rotation).toEqual({
      durationMs: 12_000,
      playbackOnly: true,
      reducedMotion: "preserve",
    });
    expect(Object.values(artwork.playbackScale).every((scale) => scale === 1)).toBe(true);
  });

  it("declares square radius and playback-state scales without vinyl-only behavior", () => {
    const artwork = resolveBuiltInTheme("echo-square").immersive.artwork;
    expect(artwork.kind).toBe("square");
    if (artwork.kind !== "square") throw new Error("expected square artwork");

    expect(artwork.size).toBe("medium");
    expect(artwork.cornerRadiusPx).toBe(24);
    expect(artwork.playbackScale.playing).toBe(1);
    for (const state of ["paused", "stopped", "idle"] as const) {
      expect(artwork.playbackScale[state]).toBe(0.82);
      expect(artwork.playbackScale[state]).toBeLessThan(artwork.playbackScale.playing);
    }
    expect(artwork.scaleTransition).toEqual({
      property: "transform",
      durationMs: 220,
      easing: "cubic-bezier(0.2, 0, 0, 1)",
      reducedMotionDurationMs: 0,
    });
    expect("vinyl" in artwork).toBe(false);
  });

  it("declares all lyric typography, distance fades, edge masks and estimated character fill", () => {
    const lyrics = resolveBuiltInTheme().lyrics;

    expect(lyrics).toMatchObject({
      fontSizePx: 18.5,
      lineHeight: 1.45,
      alignment: "start",
      currentStyle: "boldLarger",
      fontWeight: 500,
      currentFontSizePx: 24,
      currentFontWeight: 750,
      compact: {
        maxWidthPx: 1100,
        fontSizePx: 17.5,
        currentFontSizePx: 22.5,
      },
      focus: {
        fontSizePx: 20,
        currentFontSizePx: 29,
      },
      distanceFade: true,
      hoverOpacityPercent: 100,
      edgeFade: true,
      fill: "estimatedCharacters",
    });
    expect(lyrics.distanceOpacityPercent.light).toEqual([68, 56, 46, 38]);
    expect(lyrics.distanceOpacityPercent.dark).toEqual([58, 46, 36, 28]);
    expect(lyrics.edgeMaskStopsPercent.light).toEqual([0, 16, 82, 100]);
    expect(lyrics.edgeMaskStopsPercent.dark).toEqual([0, 14, 84, 100]);
    expect(lyrics.motion.styleTransitionMs).toBe(240);
    expect(lyrics.motion.fillTransitionMs).toBe(240);
    expect(lyrics.motion.fillEasing).toBe("linear");
  });

  it("reduces nonessential motion immediately while keeping lyric progress and positioning", () => {
    const { reducedMotion } = resolveBuiltInTheme().lyrics.motion;
    expect(reducedMotion.transitionMs).toBe(0);
    expect(reducedMotion.preserveFillProgress).toBe(true);
    expect(reducedMotion.preserveCurrentLineAlignment).toBe(true);
    expect(reducedMotion.smoothScroll).toBe(false);

    for (const theme of BUILT_IN_THEME_LIST) {
      expect(theme.immersive.transition.reducedMotionDurationMs).toBe(0);
      expect(theme.immersive.artwork.scaleTransition.reducedMotionDurationMs).toBe(0);
    }
  });
});
