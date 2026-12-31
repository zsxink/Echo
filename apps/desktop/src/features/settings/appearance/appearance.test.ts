import { afterEach, describe, expect, it } from "vitest";

import {
  applyAppearanceToDocument,
  parseAppearanceSelection,
  resolveAppearance,
  restoreAppearance,
} from "./appearance";

const mocks = (
  globalThis as unknown as {
    __echoTest: { setInvoke(command: string, value: unknown): void };
  }
).__echoTest;

afterEach(() => {
  localStorage.removeItem("echo-theme");
  localStorage.removeItem("echo-unrelated-test-key");
  document.documentElement.removeAttribute("style");
  delete document.documentElement.dataset.echoTheme;
  delete document.documentElement.dataset.colorScheme;
  delete document.documentElement.dataset.artworkKind;
  delete document.documentElement.dataset.immersiveBackgroundStyle;
});

describe("appearance restoration", () => {
  it("falls back independently for invalid theme and background data", () => {
    const invalidTheme = resolveAppearance({
      selectedThemeId: "removed-theme",
      immersiveBackgroundStyle: "dark",
    });
    expect(invalidTheme.selection).toEqual({
      selectedThemeId: "echo-vinyl",
      immersiveBackgroundStyle: "dark",
    });
    expect(invalidTheme.recoveryNotice).toMatch("外观偏好异常");

    const invalidBackground = resolveAppearance({
      selectedThemeId: "echo-square",
      immersiveBackgroundStyle: "blue",
    });
    expect(invalidBackground.selection).toEqual({
      selectedThemeId: "echo-square",
      immersiveBackgroundStyle: "light",
    });
    expect(parseAppearanceSelection(null)).toBeNull();
    expect(
      parseAppearanceSelection({
        selectedThemeId: "echo-square",
        immersiveBackgroundStyle: "invalid",
      }),
    ).toBeNull();
  });

  it("honours the native slot recovery diagnostic", () => {
    const restored = resolveAppearance({
      selectedThemeId: "echo-vinyl",
      immersiveBackgroundStyle: "light",
      recoveryReason: "future appearance schema version",
    });
    expect(restored.recoveryNotice).toMatch("外观偏好异常");
  });

  it("publishes the complete square definition and dark preference before React mounts", () => {
    document.documentElement.dataset.echoTheme = "echo-vinyl";
    document.documentElement.dataset.artworkKind = "vinyl";
    const restored = resolveAppearance({
      selectedThemeId: "echo-square",
      immersiveBackgroundStyle: "dark",
    });

    applyAppearanceToDocument(restored);

    const root = document.documentElement;
    expect(root.dataset.echoTheme).toBe("echo-square");
    expect(root.dataset.colorScheme).toBe("light");
    expect(root.dataset.artworkKind).toBe("square");
    expect(root.dataset.immersiveBackgroundStyle).toBe("dark");
    expect(root.style.getPropertyValue("--workspace-background")).toBe("#ffffff");
    expect(root.style.getPropertyValue("--artwork-corner-radius")).toBe("24px");
    expect(root.style.getPropertyValue("--player-background")).toBe(
      restored.theme.immersive.background.fallbackPalettes.dark.background,
    );
    expect(root.style.getPropertyValue("--lyric-current-size")).toBe("24px");
    expect(root.style.getPropertyValue("--lyric-alpha-1")).toBe("58%");
  });

  it.each(["coral", "cobalt", "turquoise"])(
    "migrates legacy frontend theme %s after a successful native read",
    async (legacyTheme) => {
      localStorage.setItem("echo-theme", legacyTheme);
      localStorage.setItem("echo-unrelated-test-key", "preserved");
      mocks.setInvoke("get_appearance_state", {
        selectedThemeId: "echo-vinyl",
        immersiveBackgroundStyle: "light",
      });

      const restored = await restoreAppearance();

      expect(restored.selection).toEqual({
        selectedThemeId: "echo-vinyl",
        immersiveBackgroundStyle: "light",
      });
      expect(restored.recoveryNotice).toBeNull();
      expect(localStorage.getItem("echo-theme")).toBeNull();
      expect(localStorage.getItem("echo-unrelated-test-key")).toBe("preserved");
    },
  );

  it("keeps the legacy frontend theme when the native appearance read fails", async () => {
    localStorage.setItem("echo-theme", "cobalt");
    localStorage.setItem("echo-unrelated-test-key", "preserved");
    mocks.setInvoke("get_appearance_state", new Error("state unavailable"));

    const restored = await restoreAppearance();

    expect(restored.selection).toEqual({
      selectedThemeId: "echo-vinyl",
      immersiveBackgroundStyle: "light",
    });
    expect(restored.recoveryNotice).toBe("外观读取失败，已恢复黑胶沉浸与素白背景");
    expect(localStorage.getItem("echo-theme")).toBe("cobalt");
    expect(localStorage.getItem("echo-unrelated-test-key")).toBe("preserved");
  });
});
