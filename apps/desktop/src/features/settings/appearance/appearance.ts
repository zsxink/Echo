import { bridge, reportBridgeFailure } from "../../../bridge";
import { notify } from "../../../app/toast";
import type {
  AppearanceSelection,
  ImmersiveBackgroundStyle,
} from "../../../ipc/ipc-types.generated";
import { calculateThemeTokens } from "../../../styles/themeTokens";
import {
  DEFAULT_THEME,
  isBuiltInThemeId,
  resolveBuiltInTheme,
  type BuiltInThemeDefinition,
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
  root.dataset.lyricCurrentStyle = theme.lyrics.currentStyle;
  root.dataset.lyricFill = theme.lyrics.fill;
  for (const [property, value] of Object.entries(
    calculateThemeTokens(theme, selection.immersiveBackgroundStyle),
  )) {
    root.style.setProperty(property, value);
  }
}
