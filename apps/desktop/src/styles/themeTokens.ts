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

function findPairedForeground(
  backgrounds: readonly string[],
  source: HctColorSource,
  variant: ThemePaletteVariant,
): string | null {
  const target = variant === "light" ? 22 : 92;
  return (
    adjustedHctColor(source, target, 12, backgrounds, WCAG_TEXT_CONTRAST) ??
    adjustedHctColor({ hue: source.hue, chroma: 0 }, target, 0, backgrounds, WCAG_TEXT_CONTRAST)
  );
}

function neutralForeground(background: string, variant: ThemePaletteVariant): string {
  const preferred = variant === "light" ? "#000000" : "#ffffff";
  const alternate = preferred === "#000000" ? "#ffffff" : "#000000";
  return contrastRatio(preferred, background) >= WCAG_TEXT_CONTRAST ? preferred : alternate;
}

function surfaceVariant(background: string, requested: ThemePaletteVariant): ThemePaletteVariant {
  const preferred = requested === "light" ? "#000000" : "#ffffff";
  return contrastRatio(preferred, background) >= WCAG_TEXT_CONTRAST
    ? requested
    : requested === "light"
      ? "dark"
      : "light";
}

function accentSource(source: string | HctColorSource, targetTone: number): HctColorSource {
  if (typeof source !== "string") return source;
  const rgb = rgbFromCssColor(source);
  return rgb ? hctFromRgb(rgb) : { hue: 20, chroma: 40, tone: targetTone };
}

function findAccentHierarchy(
  source: string | HctColorSource,
  backgrounds: readonly string[],
  variant: ThemePaletteVariant,
): AccentHierarchy | null {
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
  return null;
}

function neutralAccentHierarchy(background: string): AccentHierarchy {
  for (let channel = 0; channel <= 255; channel += 1) {
    const accent = hexFromRgb([channel, channel, channel]);
    if (contrastRatio(accent, background) < WCAG_LARGE_TEXT_CONTRAST) continue;
    for (const onAccent of ["#000000", "#ffffff"]) {
      if (contrastRatio(accent, onAccent) < WCAG_TEXT_CONTRAST) continue;
      return {
        accent,
        accentHover: accent,
        accentStrong: accent,
        accentStrongHover: accent,
        onAccent,
      };
    }
  }
  throw new Error("A neutral accent and foreground pair must exist for a concrete surface");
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
  return resolveSafePalette(
    {
      background: surface(primary, tones.background, 16),
      glow: surface(secondary, tones.glow, 24),
      glow2: surface(primary, tones.glow2, 20),
      tint: surface(primary, primary.tone ?? tones.background, 40),
      on: "",
    },
    variant,
    primary,
  );
}

function safeSurface(color: string, fallback: string): string {
  return rgbFromCssColor(color) ? color : fallback;
}

function resolveSafePalette(
  palette: ImmersivePalette,
  requestedVariant: ThemePaletteVariant,
  colorSource: string | HctColorSource = palette.tint,
): CalculatedImmersivePalette {
  const fallback = SAFE_SURFACES[requestedVariant];
  const background = safeSurface(palette.background, fallback.background);
  const glow = safeSurface(palette.glow, fallback.glow);
  const glow2 = safeSurface(palette.glow2, fallback.glow2);
  const variant = surfaceVariant(background, requestedVariant);
  const source = rgbFromCssColor(palette.tint)
    ? colorSource
    : SAFE_ACCENT_HIERARCHIES[requestedVariant].accent;
  const hct = accentSource(source, variant === "light" ? 45 : 70);
  const declaredSurfaces = [background, glow, glow2];
  const declaredOn =
    rgbFromCssColor(palette.on) &&
    minimumContrast(palette.on, declaredSurfaces) >= WCAG_TEXT_CONTRAST
      ? palette.on
      : findPairedForeground(declaredSurfaces, hct, variant);
  const declaredAccents = declaredOn
    ? findAccentHierarchy(source, declaredSurfaces, variant)
    : null;
  if (declaredOn && declaredAccents) {
    return {
      background,
      glow,
      glow2,
      tint: declaredAccents.accent,
      on: declaredOn,
      accents: declaredAccents,
    };
  }

  const compatibleOn = declaredOn ?? neutralForeground(background, variant);
  const repairSurface = (candidate: string, targetTone: number): string => {
    if (contrastRatio(compatibleOn, candidate) >= WCAG_TEXT_CONTRAST) return candidate;
    return (
      adjustedHctColor(
        accentSource(candidate, targetTone),
        targetTone,
        24,
        [compatibleOn],
        WCAG_TEXT_CONTRAST,
      ) ?? background
    );
  };
  const repairedGlow = repairSurface(glow, variant === "light" ? 84 : 32);
  const repairedGlow2 = repairSurface(glow2, variant === "light" ? 88 : 28);
  const repairedSurfaces = [background, repairedGlow, repairedGlow2];
  const repairedOn =
    declaredOn ?? findPairedForeground(repairedSurfaces, hct, variant) ?? compatibleOn;
  const repairedAccents = findAccentHierarchy(source, repairedSurfaces, variant);
  if (repairedAccents) {
    return {
      background,
      glow: repairedGlow,
      glow2: repairedGlow2,
      tint: repairedAccents.accent,
      on: repairedOn,
      accents: repairedAccents,
    };
  }

  const uniformSurfaces = [background, background, background];
  const uniformOn = neutralForeground(background, variant);
  const uniformAccents =
    findAccentHierarchy(source, uniformSurfaces, variant) ??
    findAccentHierarchy({ hue: 0, chroma: 0 }, uniformSurfaces, variant) ??
    neutralAccentHierarchy(background);
  return {
    background,
    glow: background,
    glow2: background,
    tint: uniformAccents.accent,
    on: uniformOn,
    accents: uniformAccents,
  };
}

export function ensureSafeImmersivePalette(
  palette: ImmersivePalette,
  variant: ThemePaletteVariant,
): CalculatedImmersivePalette {
  return resolveSafePalette(palette, variant);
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
  const workspaceSurfaces = [
    workspace.colors.background,
    workspace.colors.surface,
    workspace.colors.sidebar,
  ];
  const workspaceAccents =
    findAccentHierarchy(workspace.colors.accent, workspaceSurfaces, workspace.scheme) ??
    findAccentHierarchy({ hue: 0, chroma: 0 }, workspaceSurfaces, workspace.scheme);
  if (!workspaceAccents) throw new Error("Workspace surfaces have no WCAG-safe accent hierarchy");
  const distanceOpacity = lyrics.distanceFade
    ? lyrics.distanceOpacityPercent[backgroundStyle]
    : ([100, 100, 100, 100] as const);
  const edgeStops = lyrics.edgeMaskStopsPercent[backgroundStyle];
  const edgeMask = lyrics.edgeFade
    ? `linear-gradient(to bottom, transparent ${edgeStops[0]}%, var(--lyric-mask-ink) ${edgeStops[1]}%, var(--lyric-mask-ink) ${edgeStops[2]}%, transparent ${edgeStops[3]}%)`
    : "none";
  const largerCurrent = lyrics.currentStyle === "boldLarger";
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
    "--lyric-current-size": `${largerCurrent ? lyrics.currentFontSizePx : lyrics.fontSizePx}px`,
    "--lyric-current-weight": String(lyrics.currentFontWeight),
    "--lyric-compact-max-width": `${lyrics.compact.maxWidthPx}px`,
    "--lyric-compact-size": `${lyrics.compact.fontSizePx}px`,
    "--lyric-compact-current-size": `${
      largerCurrent ? lyrics.compact.currentFontSizePx : lyrics.compact.fontSizePx
    }px`,
    "--lyric-focus-size": `${lyrics.focus.fontSizePx}px`,
    "--lyric-focus-current-size": `${
      largerCurrent ? lyrics.focus.currentFontSizePx : lyrics.focus.fontSizePx
    }px`,
    "--lyric-mobile-current-size": `${
      largerCurrent ? lyrics.compact.currentFontSizePx : lyrics.fontSizePx
    }px`,
    "--lyric-alpha-1": `${distanceOpacity[0]}%`,
    "--lyric-alpha-2": `${distanceOpacity[1]}%`,
    "--lyric-alpha-3": `${distanceOpacity[2]}%`,
    "--lyric-alpha-4": `${distanceOpacity[3]}%`,
    "--lyric-theme-alpha-1": `${distanceOpacity[0]}%`,
    "--lyric-theme-alpha-2": `${distanceOpacity[1]}%`,
    "--lyric-theme-alpha-3": `${distanceOpacity[2]}%`,
    "--lyric-theme-alpha-4": `${distanceOpacity[3]}%`,
    "--lyric-hover-alpha": `${lyrics.hoverOpacityPercent}%`,
    "--lyric-edge-mask": edgeMask,
    "--lyric-theme-edge-mask": edgeMask,
    "--lyric-fill-mode": `"${lyrics.fill}"`,
    "--lyric-style-transition": `${lyrics.motion.styleTransitionMs}ms`,
    "--lyric-fill-transition": `${lyrics.motion.fillTransitionMs}ms`,
    "--lyric-fill-easing": lyrics.motion.fillEasing,
    "--lyric-reduced-motion": `${lyrics.motion.reducedMotion.transitionMs}ms`,
    "--lyric-scroll-behavior": lyrics.motion.reducedMotion.smoothScroll ? "smooth" : "auto",
  };
}
