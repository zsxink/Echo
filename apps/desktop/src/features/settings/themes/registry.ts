import { ECHO_SQUARE, ECHO_VINYL } from "./definitions";
import type { BuiltInThemeDefinition, ThemeId } from "./types";

export const BUILT_IN_THEME_IDS = Object.freeze(["echo-vinyl", "echo-square"] as const);

export const DEFAULT_THEME_ID: ThemeId = "echo-vinyl";

export const BUILT_IN_THEMES: Readonly<Record<ThemeId, BuiltInThemeDefinition>> = Object.freeze({
  "echo-vinyl": ECHO_VINYL,
  "echo-square": ECHO_SQUARE,
});

export const BUILT_IN_THEME_LIST: readonly BuiltInThemeDefinition[] = Object.freeze([
  ECHO_VINYL,
  ECHO_SQUARE,
]);

export const DEFAULT_THEME = BUILT_IN_THEMES[DEFAULT_THEME_ID];

export function isBuiltInThemeId(value: unknown): value is ThemeId {
  return typeof value === "string" && Object.prototype.hasOwnProperty.call(BUILT_IN_THEMES, value);
}

export function resolveBuiltInTheme(themeId?: unknown): BuiltInThemeDefinition {
  return isBuiltInThemeId(themeId) ? BUILT_IN_THEMES[themeId] : DEFAULT_THEME;
}
