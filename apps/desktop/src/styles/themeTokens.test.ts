import { Hct, argbFromRgb } from "@material/material-color-utilities";
import { afterEach, describe, expect, it } from "vitest";

import { applyAppearanceToDocument, resolveAppearance } from "../features/settings/appearance";
import {
  BUILT_IN_THEME_LIST,
  DEFAULT_THEME,
  type BuiltInThemeDefinition,
  type ImmersivePalette,
  type LyricCurrentStyle,
} from "../features/settings/themes";
import {
  contrastRatio,
  hctToRgb,
  hexFromRgb,
  minimumContrast,
  relativeLuminance,
  rgbFromCssColor,
} from "./colorContrast";
import {
  calculateArtworkPalette,
  calculateThemeTokens,
  ensureSafeImmersivePalette,
  WCAG_LARGE_TEXT_CONTRAST,
  WCAG_TEXT_CONTRAST,
  type CalculatedImmersivePalette,
  type ThemePaletteVariant,
} from "./themeTokens";

function expectSafePalette(palette: CalculatedImmersivePalette): void {
  const surfaces = [palette.background, palette.glow, palette.glow2];
  expect(minimumContrast(palette.on, surfaces)).toBeGreaterThanOrEqual(WCAG_TEXT_CONTRAST);
  const accents = [
    palette.accents.accent,
    palette.accents.accentHover,
    palette.accents.accentStrong,
    palette.accents.accentStrongHover,
  ];
  for (const accent of accents) {
    expect(minimumContrast(accent, surfaces)).toBeGreaterThanOrEqual(WCAG_LARGE_TEXT_CONTRAST);
    expect(contrastRatio(accent, palette.accents.onAccent)).toBeGreaterThanOrEqual(
      WCAG_TEXT_CONTRAST,
    );
  }
}

function paletteFromTokens(tokens: Readonly<Record<string, string>>): CalculatedImmersivePalette {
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

function source(rgb: readonly [number, number, number]): Hct {
  return Hct.fromInt(argbFromRgb(...rgb));
}

function withBackground(
  theme: BuiltInThemeDefinition,
  background: BuiltInThemeDefinition["immersive"]["background"],
): BuiltInThemeDefinition {
  return { ...theme, immersive: { ...theme.immersive, background } };
}

afterEach(() => {
  document.documentElement.removeAttribute("style");
  delete document.documentElement.dataset.echoTheme;
  delete document.documentElement.dataset.colorScheme;
  delete document.documentElement.dataset.artworkKind;
  delete document.documentElement.dataset.immersiveBackgroundStyle;
  delete document.documentElement.dataset.lyricCurrentStyle;
  delete document.documentElement.dataset.lyricFill;
});

describe("HCT to RGB and WCAG checks", () => {
  it("measures standard relative luminance and contrast", () => {
    expect(relativeLuminance([0, 0, 0])).toBe(0);
    expect(relativeLuminance([255, 255, 255])).toBe(1);
    expect(contrastRatio("#000000", "#ffffff")).toBe(21);
    expect(contrastRatio("#777777", "#ffffff")).toBeCloseTo(4.478, 3);
  });

  it("uses the concrete sRGB produced by HCT rather than its requested tone", () => {
    const rgb = hctToRgb({ hue: 25, chroma: 120 }, 52);
    expect(
      rgb.every((channel) => Number.isInteger(channel) && channel >= 0 && channel <= 255),
    ).toBe(true);
    expect(rgbFromCssColor(hexFromRgb(rgb))).toEqual(rgb);
    expect(contrastRatio(hexFromRgb(rgb), "#ffffff")).toBeCloseTo(
      contrastRatio(rgb, [255, 255, 255] as const),
    );
  });

  it("reads the existing OKLCH workspace accent before checking it", () => {
    const rgb = rgbFromCssColor(DEFAULT_THEME.workspace.colors.accent);
    expect(rgb).not.toBeNull();
    expect(rgb?.every((channel) => channel >= 0 && channel <= 255)).toBe(true);
  });
});

describe("artwork token calculation", () => {
  it.each([
    ["highlight", [250, 250, 246] as const],
    ["deep", [4, 7, 18] as const],
    ["low saturation", [124, 126, 125] as const],
    ["black", [0, 0, 0] as const],
    ["white", [255, 255, 255] as const],
    ["saturated yellow", [255, 238, 0] as const],
    ["saturated blue", [0, 48, 255] as const],
  ])("derives readable foreground and accent levels for %s artwork", (_name, rgb) => {
    for (const variant of ["light", "dark"] as const) {
      const palette = calculateArtworkPalette(source(rgb), source(rgb), variant);
      expectSafePalette(palette);
      expect(calculateArtworkPalette(source(rgb), source(rgb), variant)).toEqual(palette);
    }
  });

  it.each(["light", "dark"] as const)(
    "repairs unsafe declared fallback colors in %s mode",
    (variant) => {
      const unsafeColor = variant === "light" ? "#ffffff" : "#000000";
      const unsafe: ImmersivePalette = {
        background: unsafeColor,
        glow: unsafeColor,
        glow2: unsafeColor,
        tint: unsafeColor,
        on: unsafeColor,
      };
      expectSafePalette(ensureSafeImmersivePalette(unsafe, variant));
    },
  );

  it("uses concrete safe surfaces when declared fallback colors cannot be parsed", () => {
    const palette = ensureSafeImmersivePalette(
      {
        background: "var(--unknown)",
        glow: "transparent",
        glow2: "linear-gradient(#fff, #000)",
        tint: "currentColor",
        on: "inherit",
      },
      "light",
    );
    expect(palette.background).toBe("#f7f4f2");
    expectSafePalette(palette);
  });

  it.each([
    ["#000000", "#ffffff", "#f7f4f2", "light"],
    ["#ffffff", "#1b171b", "#2d252d", "dark"],
    ["not-a-color", "#000000", "#ffffff", "light"],
  ] as const)(
    "repairs every incompatible surface while preserving a valid main background %s",
    (background, glow, glow2, variant) => {
      const palette = ensureSafeImmersivePalette(
        { background, glow, glow2, tint: glow, on: glow2 },
        variant,
      );
      if (background !== "not-a-color") expect(palette.background).toBe(background);
      expectSafePalette(palette);
    },
  );
});

describe("shared preview and applied theme tokens", () => {
  it.each(
    BUILT_IN_THEME_LIST.flatMap((theme) =>
      (["light", "dark"] as const).map((style) => [theme.id, theme, style] as const),
    ),
  )("applies exactly the calculated preview tokens for %s and %s", (_id, theme, style) => {
    const preview = calculateThemeTokens(theme, style);
    applyAppearanceToDocument(
      resolveAppearance({ selectedThemeId: theme.id, immersiveBackgroundStyle: style }),
    );

    for (const [property, value] of Object.entries(preview)) {
      expect(document.documentElement.style.getPropertyValue(property), property).toBe(value);
    }
  });

  it("checks every workspace accent level with its paired foreground", () => {
    const tokens = calculateThemeTokens(DEFAULT_THEME, "light");
    const surfaces = [
      DEFAULT_THEME.workspace.colors.background,
      DEFAULT_THEME.workspace.colors.surface,
      DEFAULT_THEME.workspace.colors.sidebar,
    ];
    for (const property of [
      "--accent",
      "--accent-hover",
      "--accent-strong",
      "--accent-strong-hover",
    ]) {
      expect(minimumContrast(tokens[property], surfaces)).toBeGreaterThanOrEqual(
        WCAG_LARGE_TEXT_CONTRAST,
      );
      expect(contrastRatio(tokens[property], tokens["--on-accent"])).toBeGreaterThanOrEqual(
        WCAG_TEXT_CONTRAST,
      );
    }
  });

  it("supports an artworkDark declaration without enabling it in either built-in theme", () => {
    for (const theme of BUILT_IN_THEME_LIST) {
      expect(theme.immersive.background.mode).toBe("artworkLight");
    }
    const declaredDark = withBackground(DEFAULT_THEME, {
      ...DEFAULT_THEME.immersive.background,
      mode: "artworkDark",
    });
    const tokens = calculateThemeTokens(declaredDark, "dark");
    const palette = ensureSafeImmersivePalette(
      declaredDark.immersive.background.fallbackPalettes.dark,
      "dark",
    );
    expect(tokens["--player-background"]).toBe(palette.background);
    expect(tokens["--player-on"]).toBe(palette.on);
    expectSafePalette(palette);
  });

  it.each([
    ["#000000", "light"],
    ["#ffffff", "dark"],
  ] as const)("checks fixed background %s with the same fallback path", (color, style) => {
    const fixed = withBackground(DEFAULT_THEME, {
      ...DEFAULT_THEME.immersive.background,
      mode: "fixed",
      fixed: { kind: "solid", color },
    });
    const tokens = calculateThemeTokens(fixed, style as ThemePaletteVariant);
    expect(tokens["--player-background"]).toBe(color);
    expectSafePalette(paletteFromTokens(tokens));
  });
});

describe("declarative lyric tokens", () => {
  it.each([
    ["bold", "18.5px", "17.5px", "20px", "18.5px"],
    ["boldLarger", "24px", "22.5px", "29px", "22.5px"],
    ["accent", "18.5px", "17.5px", "20px", "18.5px"],
  ] as const)(
    "maps %s to explicit normal, compact, focus and mobile current sizes",
    (
      currentStyle: LyricCurrentStyle,
      currentSize,
      compactCurrentSize,
      focusCurrentSize,
      mobileCurrentSize,
    ) => {
      const theme: BuiltInThemeDefinition = {
        ...DEFAULT_THEME,
        lyrics: { ...DEFAULT_THEME.lyrics, currentStyle },
      };
      const tokens = calculateThemeTokens(theme, "light");

      expect(tokens["--lyric-current-size"]).toBe(currentSize);
      expect(tokens["--lyric-compact-current-size"]).toBe(compactCurrentSize);
      expect(tokens["--lyric-focus-current-size"]).toBe(focusCurrentSize);
      expect(tokens["--lyric-mobile-current-size"]).toBe(mobileCurrentSize);
      expect(tokens["--lyric-current-weight"]).toBe("750");
    },
  );

  it.each(["light", "dark"] as const)(
    "publishes the fixed %s hierarchy and all layout typography",
    (style) => {
      const tokens = calculateThemeTokens(DEFAULT_THEME, style);
      const expectedAlpha = style === "light" ? [68, 56, 46, 38] : [58, 46, 36, 28];
      const expectedStops = style === "light" ? [0, 16, 82, 100] : [0, 14, 84, 100];

      expect(tokens["--lyric-size"]).toBe("18.5px");
      expect(tokens["--lyric-leading"]).toBe("1.45");
      expect(tokens["--lyric-align"]).toBe("start");
      expect(tokens["--lyric-weight"]).toBe("500");
      expect(tokens["--lyric-current-size"]).toBe("24px");
      expect(tokens["--lyric-current-weight"]).toBe("750");
      expect(tokens["--lyric-compact-max-width"]).toBe("1100px");
      expect(tokens["--lyric-compact-size"]).toBe("17.5px");
      expect(tokens["--lyric-compact-current-size"]).toBe("22.5px");
      expect(tokens["--lyric-focus-size"]).toBe("20px");
      expect(tokens["--lyric-focus-current-size"]).toBe("29px");
      expect(tokens["--lyric-mobile-current-size"]).toBe("22.5px");
      for (const [index, alpha] of expectedAlpha.entries()) {
        expect(tokens[`--lyric-alpha-${index + 1}`]).toBe(`${alpha}%`);
        expect(tokens[`--lyric-theme-alpha-${index + 1}`]).toBe(`${alpha}%`);
      }
      expect(tokens["--lyric-edge-mask"]).toBe(
        `linear-gradient(to bottom, transparent ${expectedStops[0]}%, var(--lyric-mask-ink) ${expectedStops[1]}%, var(--lyric-mask-ink) ${expectedStops[2]}%, transparent ${expectedStops[3]}%)`,
      );
      expect(tokens["--lyric-theme-edge-mask"]).toBe(tokens["--lyric-edge-mask"]);
    },
  );

  it("publishes 100% hover recovery and declared style/fill motion", () => {
    const tokens = calculateThemeTokens(DEFAULT_THEME, "light");
    expect(tokens["--lyric-hover-alpha"]).toBe("100%");
    expect(tokens["--lyric-fill-mode"]).toBe('"estimatedCharacters"');
    expect(tokens["--lyric-style-transition"]).toBe("240ms");
    expect(tokens["--lyric-fill-transition"]).toBe("240ms");
    expect(tokens["--lyric-fill-easing"]).toBe("linear");
    expect(tokens["--lyric-reduced-motion"]).toBe("0ms");
    expect(tokens["--lyric-scroll-behavior"]).toBe("auto");
  });

  it("keeps distanceFade=false and edgeFade=false in both background styles", () => {
    const theme: BuiltInThemeDefinition = {
      ...DEFAULT_THEME,
      lyrics: { ...DEFAULT_THEME.lyrics, distanceFade: false, edgeFade: false },
    };
    for (const style of ["light", "dark"] as const) {
      const tokens = calculateThemeTokens(theme, style);
      for (const index of [1, 2, 3, 4]) {
        expect(tokens[`--lyric-alpha-${index}`]).toBe("100%");
        expect(tokens[`--lyric-theme-alpha-${index}`]).toBe("100%");
      }
      expect(tokens["--lyric-edge-mask"]).toBe("none");
      expect(tokens["--lyric-theme-edge-mask"]).toBe("none");
    }
  });

  it("publishes alignment and every fill mode without branching on theme identity", () => {
    for (const fill of ["none", "line", "estimatedCharacters"] as const) {
      const theme: BuiltInThemeDefinition = {
        ...DEFAULT_THEME,
        lyrics: { ...DEFAULT_THEME.lyrics, alignment: "center", fill },
      };
      const tokens = calculateThemeTokens(theme, "dark");
      expect(tokens["--lyric-align"]).toBe("center");
      expect(tokens["--lyric-fill-mode"]).toBe(`"${fill}"`);
    }
  });
});
