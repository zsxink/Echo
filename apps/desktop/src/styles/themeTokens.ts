import type {
  BuiltInThemeDefinition,
  ImmersivePalette,
  ThemeBackground,
} from "../features/settings/themes/types.ts";
import {
  contrastRatio,
  hctFromRgb,
  hctToRgb,
  hexFromRgb,
  minimumContrast,
  rgbFromCssColor,
  type HctColorSource,
} from "./colorContrast.ts";

export const WCAG_TEXT_CONTRAST = 4.5;
export const WCAG_LARGE_TEXT_CONTRAST = 3;

export type ThemePaletteVariant = "light" | "dark";

export interface AccentHierarchy {
  readonly accent: string;
  readonly accentHover: string;
  readonly accentStrong: string;
  readonly accentStrongHover: string;
  readonly onAccent: string;
}

export interface CalculatedImmersivePalette extends ImmersivePalette {
  readonly accents: AccentHierarchy;
}

const SAFE_ACCENT_HIERARCHIES: Readonly<
  Record<ThemePaletteVariant, Omit<AccentHierarchy, "onAccent">>
> = {
  light: {
    accent: "#b8483a",
    accentHover: "#a53e33",
    accentStrong: "#92362d",
    accentStrongHover: "#833028",
  },
  dark: {
    accent: "#d97762",
    accentHover: "#e48974",
    accentStrong: "#eb9a86",
    accentStrongHover: "#f2ab99",
  },
};

const SAFE_SURFACES = {
  light: { background: "#f7f4f2", glow: "#efe7e2", glow2: "#f3ebe8" },
  dark: { background: "#1b171b", glow: "#2d252d", glow2: "#33262a" },
} as const;

function candidateTones(target: number): number[] {
  return Array.from({ length: 101 }, (_, tone) => tone).sort(
    (first, second) => Math.abs(first - target) - Math.abs(second - target) || first - second,
  );
}

function adjustedHctColor(
  source: HctColorSource,
  targetTone: number,
  chromaCap: number,
  backgrounds: readonly string[],
  minimumRatio: number,
  pairedForeground?: string,
): string | null {
  for (const tone of candidateTones(targetTone)) {
    const candidate = hexFromRgb(
      hctToRgb({ hue: source.hue, chroma: Math.min(source.chroma, chromaCap) }, tone),
    );
    if (minimumContrast(candidate, backgrounds) < minimumRatio) continue;
    if (pairedForeground && contrastRatio(candidate, pairedForeground) < WCAG_TEXT_CONTRAST) {
      continue;
    }
    return candidate;
  }
  return null;
}

function bestNeutralForeground(backgrounds: readonly string[]): string {
  return ["#000000", "#ffffff"].sort(
    (first, second) => minimumContrast(second, backgrounds) - minimumContrast(first, backgrounds),
  )[0];
}

export function derivePairedForeground(
  backgrounds: readonly string[],
  source: HctColorSource,
  variant: ThemePaletteVariant,
): string {
  const target = variant === "light" ? 22 : 92;
  const adjusted = adjustedHctColor(source, target, 12, backgrounds, WCAG_TEXT_CONTRAST);
  if (adjusted) return adjusted;
  const neutral = adjustedHctColor(
    { hue: source.hue, chroma: 0 },
    target,
    0,
    backgrounds,
    WCAG_TEXT_CONTRAST,
  );
  return neutral ?? bestNeutralForeground(backgrounds);
}

function accentSource(source: string | HctColorSource, targetTone: number): HctColorSource {
  if (typeof source !== "string") return source;
  const rgb = rgbFromCssColor(source);
  return rgb ? hctFromRgb(rgb) : { hue: 20, chroma: 40, tone: targetTone };
}

function safeAccentFallback(
  backgrounds: readonly string[],
  variant: ThemePaletteVariant,
): AccentHierarchy {
  const fallback = SAFE_ACCENT_HIERARCHIES[variant];
  const colors = Object.values(fallback);
  const preferred = variant === "light" ? "#ffffff" : "#000000";
  const onAccent =
    minimumContrast(preferred, colors) >= WCAG_TEXT_CONTRAST
      ? preferred
      : bestNeutralForeground([...colors, ...backgrounds]);
  return { ...fallback, onAccent };
}

export function deriveAccentHierarchy(
  source: string | HctColorSource,
  backgrounds: readonly string[],
  variant: ThemePaletteVariant,
): AccentHierarchy {
  const targetTones = variant === "light" ? [45, 40, 35, 30] : [70, 75, 80, 85];
  const hct = accentSource(source, targetTones[0]);
  const sourceRgb = typeof source === "string" ? rgbFromCssColor(source) : null;
  const initial = sourceRgb
    ? hexFromRgb(sourceRgb)
    : hexFromRgb(hctToRgb(hct, hct.tone ?? targetTones[0]));
  const preferredOn = variant === "light" ? "#ffffff" : "#000000";

  for (const onAccent of [preferredOn, preferredOn === "#ffffff" ? "#000000" : "#ffffff"]) {
    const initialIsSafe =
      minimumContrast(initial, backgrounds) >= WCAG_LARGE_TEXT_CONTRAST &&
      contrastRatio(initial, onAccent) >= WCAG_TEXT_CONTRAST;
    const accent = initialIsSafe
      ? initial
      : adjustedHctColor(hct, targetTones[0], 48, backgrounds, WCAG_LARGE_TEXT_CONTRAST, onAccent);
    if (!accent) continue;
    const levels = [accent];
    let valid = true;
    for (const targetTone of targetTones.slice(1)) {
      const adjusted = adjustedHctColor(
        hct,
        targetTone,
        48,
        backgrounds,
        WCAG_LARGE_TEXT_CONTRAST,
        onAccent,
      );
      if (!adjusted) {
        valid = false;
        break;
      }
      levels.push(adjusted);
    }
    if (valid) {
      return {
        accent: levels[0],
        accentHover: levels[1],
        accentStrong: levels[2],
        accentStrongHover: levels[3],
        onAccent,
      };
    }
  }
  return safeAccentFallback(backgrounds, variant);
}

export function calculateArtworkPalette(
  primary: HctColorSource,
  secondary: HctColorSource,
  variant: ThemePaletteVariant,
  neutral = false,
): CalculatedImmersivePalette {
  const tones =
    variant === "light"
      ? { background: 92, glow: 84, glow2: 88 }
      : { background: 24, glow: 32, glow2: 28 };
  const surface = (source: HctColorSource, tone: number, chromaCap: number) =>
    hexFromRgb(
      hctToRgb({ hue: source.hue, chroma: neutral ? 0 : Math.min(source.chroma, chromaCap) }, tone),
    );
  const background = surface(primary, tones.background, 16);
  const glow = surface(secondary, tones.glow, 24);
  const glow2 = surface(primary, tones.glow2, 20);
  const surfaces = [background, glow, glow2];
  const accents = deriveAccentHierarchy(
    { hue: primary.hue, chroma: neutral ? 0 : Math.min(primary.chroma, 40), tone: primary.tone },
    surfaces,
    variant,
  );
  return {
    background,
    glow,
    glow2,
    tint: accents.accent,
    on: derivePairedForeground(surfaces, primary, variant),
    accents,
  };
}

function safeSurface(color: string, fallback: string): string {
  return rgbFromCssColor(color) ? color : fallback;
}

export function ensureSafeImmersivePalette(
  palette: ImmersivePalette,
  variant: ThemePaletteVariant,
): CalculatedImmersivePalette {
  const fallback = SAFE_SURFACES[variant];
  const background = safeSurface(palette.background, fallback.background);
  const glow = safeSurface(palette.glow, fallback.glow);
  const glow2 = safeSurface(palette.glow2, fallback.glow2);
  const surfaces = [background, glow, glow2];
  const source = rgbFromCssColor(palette.tint)
    ? palette.tint
    : SAFE_ACCENT_HIERARCHIES[variant].accent;
  const accents = deriveAccentHierarchy(source, surfaces, variant);
  const declaredOnIsSafe =
    rgbFromCssColor(palette.on) && minimumContrast(palette.on, surfaces) >= WCAG_TEXT_CONTRAST;
  return {
    background,
    glow,
    glow2,
    tint: accents.accent,
    on: declaredOnIsSafe
      ? palette.on
      : derivePairedForeground(
          surfaces,
          accentSource(accents.accent, variant === "light" ? 22 : 92),
          variant,
        ),
    accents,
  };
}

function backgroundCss(background: ThemeBackground): string {
  return background.kind === "solid" ? background.color : background.css;
}

export function calculateThemeTokens(
  theme: BuiltInThemeDefinition,
  backgroundStyle: ThemePaletteVariant,
): Readonly<Record<string, string>> {
  const { workspace, immersive, lyrics } = theme;
  const declaredPalette = immersive.background.fallbackPalettes[backgroundStyle];
  const fixedBackground = immersive.background.fixed;
  const palette = ensureSafeImmersivePalette(
    immersive.background.mode === "fixed" && fixedBackground.kind === "solid"
      ? { ...declaredPalette, background: fixedBackground.color }
      : declaredPalette,
    backgroundStyle,
  );
  const workspaceAccents = deriveAccentHierarchy(
    workspace.colors.accent,
    [workspace.colors.background, workspace.colors.surface, workspace.colors.sidebar],
    workspace.scheme,
  );
  const distanceOpacity = lyrics.distanceFade
    ? lyrics.distanceOpacityPercent[backgroundStyle]
    : ([100, 100, 100, 100] as const);
  const edgeStops = lyrics.edgeMaskStopsPercent[backgroundStyle];
  return {
    "--workspace-background": backgroundCss(workspace.background),
    "--surface": workspace.colors.surface,
    "--surface-raised": workspace.colors.background,
    "--panel-bg": workspace.colors.sidebar,
    "--sidebar-base": workspace.colors.sidebar,
    "--sidebar-bg": `color-mix(in oklab, ${workspace.colors.accent} ${workspace.material.sidebarAccentMixPercent}%, ${workspace.colors.sidebar})`,
    "--fg": workspace.colors.foreground,
    "--muted": workspace.colors.muted,
    "--accent": workspaceAccents.accent,
    "--accent-hover": workspaceAccents.accentHover,
    "--accent-strong": workspaceAccents.accentStrong,
    "--accent-strong-hover": workspaceAccents.accentStrongHover,
    "--on-accent": workspaceAccents.onAccent,
    "--border": workspace.colors.border,
    "--menu-material": workspace.material.overlays.menu,
    "--panel-material": workspace.material.overlays.panel,
    "--scrim": workspace.material.overlays.scrim,
    "--toast-material": workspace.material.overlays.toast,
    "--toast-on": workspace.material.overlays.toastForeground,
    "--shadow-menu": workspace.material.shadows.menu,
    "--shadow-modal": workspace.material.shadows.modal,
    "--shadow-control": workspace.material.shadows.control,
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
    "--artwork-kind": `"${immersive.artwork.kind}"`,
    "--artwork-corner-radius": `${immersive.artwork.cornerRadiusPx}px`,
    "--motion-base": `${immersive.transition.enterDurationMs}ms`,
    "--motion-exit": `${immersive.transition.exitDurationMs}ms`,
    "--ease": immersive.transition.easing,
    "--lyric-size": `${lyrics.fontSizePx}px`,
    "--lyric-leading": String(lyrics.lineHeight),
    "--lyric-align": lyrics.alignment,
    "--lyric-weight": String(lyrics.fontWeight),
    "--lyric-current-size": `${lyrics.currentFontSizePx}px`,
    "--lyric-current-weight": String(lyrics.currentFontWeight),
    "--lyric-alpha-1": `${distanceOpacity[0]}%`,
    "--lyric-alpha-2": `${distanceOpacity[1]}%`,
    "--lyric-alpha-3": `${distanceOpacity[2]}%`,
    "--lyric-alpha-4": `${distanceOpacity[3]}%`,
    "--lyric-edge-mask": lyrics.edgeFade
      ? `linear-gradient(to bottom, transparent ${edgeStops[0]}%, var(--lyric-mask-ink) ${edgeStops[1]}%, var(--lyric-mask-ink) ${edgeStops[2]}%, transparent ${edgeStops[3]}%)`
      : "none",
  };
}
