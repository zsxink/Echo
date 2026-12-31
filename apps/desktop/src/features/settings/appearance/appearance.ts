import { bridge, reportBridgeFailure } from "../../../bridge";
import { notify } from "../../../app/toast";
import type {
  AppearanceSelection,
  ImmersiveBackgroundStyle,
} from "../../../ipc/ipc-types.generated";
import {
  DEFAULT_THEME,
  isBuiltInThemeId,
  resolveBuiltInTheme,
  type BuiltInThemeDefinition,
  type ThemeBackground,
} from "../themes";

export const DEFAULT_IMMERSIVE_BACKGROUND_STYLE: ImmersiveBackgroundStyle = "light";

export const DEFAULT_APPEARANCE_SELECTION: AppearanceSelection = Object.freeze({
  selectedThemeId: DEFAULT_THEME.id,
  immersiveBackgroundStyle: DEFAULT_IMMERSIVE_BACKGROUND_STYLE,
});

export interface ResolvedAppearance {
  readonly selection: AppearanceSelection;
  readonly theme: BuiltInThemeDefinition;
  readonly recoveryNotice: string | null;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

export function isImmersiveBackgroundStyle(value: unknown): value is ImmersiveBackgroundStyle {
  return value === "light" || value === "dark";
}

export function parseAppearanceSelection(value: unknown): AppearanceSelection | null {
  if (!isRecord(value)) return null;
  const selectedThemeId = value.selectedThemeId;
  const immersiveBackgroundStyle = value.immersiveBackgroundStyle;
  if (!isBuiltInThemeId(selectedThemeId) || !isImmersiveBackgroundStyle(immersiveBackgroundStyle)) {
    return null;
  }
  return { selectedThemeId, immersiveBackgroundStyle };
}

export function resolveAppearance(value: unknown): ResolvedAppearance {
  const record = isRecord(value) ? value : {};
  const rawThemeId = record.selectedThemeId;
  const rawBackgroundStyle = record.immersiveBackgroundStyle;
  const theme = resolveBuiltInTheme(rawThemeId);
  const immersiveBackgroundStyle = isImmersiveBackgroundStyle(rawBackgroundStyle)
    ? rawBackgroundStyle
    : DEFAULT_IMMERSIVE_BACKGROUND_STYLE;
  const recovered =
    theme.id !== rawThemeId ||
    immersiveBackgroundStyle !== rawBackgroundStyle ||
    (typeof record.recoveryReason === "string" && record.recoveryReason.length > 0);

  return {
    selection: {
      selectedThemeId: theme.id,
      immersiveBackgroundStyle,
    },
    theme,
    recoveryNotice: recovered ? "外观偏好异常，已恢复安全默认设置" : null,
  };
}

export const DEFAULT_APPEARANCE = resolveAppearance(DEFAULT_APPEARANCE_SELECTION);

const LEGACY_THEME_STORAGE_KEY = "echo-theme";

function clearLegacyThemePreference(): void {
  try {
    localStorage.removeItem(LEGACY_THEME_STORAGE_KEY);
  } catch {
    // Storage may be unavailable; the restored native appearance remains valid.
  }
}

export async function restoreAppearance(): Promise<ResolvedAppearance> {
  try {
    const restored = resolveAppearance(await bridge.call("get_appearance_state"));
    clearLegacyThemePreference();
    if (restored.recoveryNotice) notify({ message: restored.recoveryNotice, error: true });
    return restored;
  } catch (error) {
    reportBridgeFailure("get_appearance_state", error);
    const recovered = resolveAppearance(DEFAULT_APPEARANCE_SELECTION);
    const recoveryNotice = "外观读取失败，已恢复黑胶沉浸与素白背景";
    notify({ message: recoveryNotice, error: true });
    return { ...recovered, recoveryNotice };
  }
}

function backgroundCss(background: ThemeBackground): string {
  return background.kind === "solid" ? background.color : background.css;
}

function semanticProperties(
  theme: BuiltInThemeDefinition,
  backgroundStyle: ImmersiveBackgroundStyle,
): Readonly<Record<string, string>> {
  const { workspace, immersive, lyrics } = theme;
  const palette = immersive.background.fallbackPalettes[backgroundStyle];
  const distanceOpacity = lyrics.distanceFade
    ? lyrics.distanceOpacityPercent[backgroundStyle]
    : ([100, 100, 100, 100] as const);
  const edgeStops = lyrics.edgeMaskStopsPercent[backgroundStyle];
  const properties: Record<string, string> = {
    "--workspace-background": backgroundCss(workspace.background),
    "--surface": workspace.colors.surface,
    "--surface-raised": workspace.colors.background,
    "--panel-bg": workspace.colors.sidebar,
    "--sidebar-base": workspace.colors.sidebar,
    "--sidebar-bg": `color-mix(in oklab, ${workspace.colors.accent} ${workspace.material.sidebarAccentMixPercent}%, ${workspace.colors.sidebar})`,
    "--fg": workspace.colors.foreground,
    "--muted": workspace.colors.muted,
    "--accent": workspace.colors.accent,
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
  return properties;
}

export function applyAppearanceToDocument(
  appearance: ResolvedAppearance,
  documentTarget: Document = document,
): void {
  const root = documentTarget.documentElement;
  const { theme, selection } = appearance;
  root.dataset.echoTheme = theme.id;
  root.dataset.colorScheme = theme.workspace.scheme;
  root.dataset.artworkKind = theme.immersive.artwork.kind;
  root.dataset.immersiveBackgroundStyle = selection.immersiveBackgroundStyle;
  for (const [property, value] of Object.entries(
    semanticProperties(theme, selection.immersiveBackgroundStyle),
  )) {
    root.style.setProperty(property, value);
  }
}
