export {
  applyAppearanceToDocument,
  DEFAULT_APPEARANCE,
  DEFAULT_APPEARANCE_SELECTION,
  DEFAULT_IMMERSIVE_BACKGROUND_STYLE,
  isImmersiveBackgroundStyle,
  parseAppearanceSelection,
  resolveAppearance,
  restoreAppearance,
} from "./appearance";
export type { ResolvedAppearance } from "./appearance";
export { AppearanceProvider } from "./AppearanceProvider";
export { useAppearance } from "./appearanceContext";
export type { AppearanceContextValue } from "./appearanceContext";
