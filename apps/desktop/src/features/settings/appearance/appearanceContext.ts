import { createContext, useContext } from "react";

import type {
  AppearanceSelection,
  ImmersiveBackgroundStyle,
} from "../../../ipc/ipc-types.generated";
import type { BuiltInThemeDefinition, ThemeId } from "../themes";

export interface AppearanceContextValue {
  readonly selection: AppearanceSelection;
  readonly theme: BuiltInThemeDefinition;
  readonly selectedThemeId: ThemeId;
  readonly immersiveBackgroundStyle: ImmersiveBackgroundStyle;
  readonly selectTheme: (themeId: ThemeId) => Promise<boolean>;
  readonly setImmersiveBackgroundStyle: (style: ImmersiveBackgroundStyle) => Promise<boolean>;
}

export const AppearanceContext = createContext<AppearanceContextValue | null>(null);

export function useAppearance(): AppearanceContextValue {
  const context = useContext(AppearanceContext);
  if (!context) throw new Error("useAppearance must be used within AppearanceProvider");
  return context;
}
