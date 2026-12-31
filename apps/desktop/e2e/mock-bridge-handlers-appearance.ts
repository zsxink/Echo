/** In-memory built-in appearance selection for browser E2E. */
import type { AppearanceThemeId, ImmersiveBackgroundStyle } from "../src/ipc/ipc-types.generated";
import type { Command, Handler } from "./mock-bridge-commands";

function isThemeId(value: unknown): value is AppearanceThemeId {
  return value === "echo-vinyl" || value === "echo-square";
}

function isBackgroundStyle(value: unknown): value is ImmersiveBackgroundStyle {
  return value === "light" || value === "dark";
}

/** Build the appearance handler table for the mock backend. */
export function buildAppearanceHandlers(): Partial<Record<Command, Handler>> {
  return {
    get_appearance_state: (_args, state) => state.appearance,
    set_appearance_theme: ({ themeId }, state) => {
      if (!isThemeId(themeId)) throw new Error("unknown mock appearance theme");
      state.appearance = {
        selectedThemeId: themeId,
        immersiveBackgroundStyle: state.appearance.immersiveBackgroundStyle,
      };
      return state.appearance;
    },
    set_immersive_background_style: ({ style }, state) => {
      if (!isBackgroundStyle(style)) throw new Error("unknown mock immersive background style");
      state.appearance = {
        selectedThemeId: state.appearance.selectedThemeId,
        immersiveBackgroundStyle: style,
      };
      return state.appearance;
    },
  };
}
