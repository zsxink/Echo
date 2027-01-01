import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ToastView } from "../../../app/ToastView";
import type {
  AppearanceSelection,
  ImmersiveBackgroundStyle,
} from "../../../ipc/ipc-types.generated";
import { calculateThemeTokens } from "../../../styles/themeTokens";
import { SettingsView } from "../SettingsView";
import { resolveBuiltInTheme, type ThemeId } from "../themes";
import { AppearanceProvider } from "./AppearanceProvider";
import { DEFAULT_APPEARANCE_SELECTION, resolveAppearance, restoreAppearance } from "./appearance";

const mocks = (
  globalThis as unknown as {
    __echoTest: {
      setInvoke(command: string, value: unknown): void;
    };
  }
).__echoTest;

function selection(
  selectedThemeId: ThemeId = DEFAULT_APPEARANCE_SELECTION.selectedThemeId,
  immersiveBackgroundStyle: ImmersiveBackgroundStyle = DEFAULT_APPEARANCE_SELECTION.immersiveBackgroundStyle,
): AppearanceSelection {
  return { selectedThemeId, immersiveBackgroundStyle };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, resolve, reject };
}

function renderBackgroundSettings(initial = selection()) {
  render(
    <AppearanceProvider initialAppearance={resolveAppearance(initial)}>
      <SettingsView onClose={() => undefined} />
      <ToastView />
    </AppearanceProvider>,
  );
  const region = screen.getByRole("region", { name: "沉浸式播放器" });
  const group = within(region).getByRole("radiogroup", {
    name: "沉浸式播放器背景风格",
  });
  return {
    region,
    group,
    light: within(group).getByRole("radio", { name: "素白" }),
    dark: within(group).getByRole("radio", { name: "深邃" }),
  };
}

function backgroundSaveCalls() {
  return vi
    .mocked(invoke)
    .mock.calls.filter(([command]) => command === "set_immersive_background_style");
}

function expectedTokens(themeId: ThemeId, style: ImmersiveBackgroundStyle) {
  return calculateThemeTokens(resolveBuiltInTheme(themeId), style);
}

beforeEach(() => {
  mocks.setInvoke("get_close_behavior", "exit");
});

afterEach(() => {
  document.documentElement.removeAttribute("style");
  delete document.documentElement.dataset.echoTheme;
  delete document.documentElement.dataset.colorScheme;
  delete document.documentElement.dataset.artworkKind;
  delete document.documentElement.dataset.immersiveBackgroundStyle;
});

describe("ImmersiveBackgroundSettings", () => {
  it("uses the shared light default and explains the independent local preference", () => {
    const { region, group, light, dark } = renderBackgroundSettings();
    const expected = expectedTokens(
      DEFAULT_APPEARANCE_SELECTION.selectedThemeId,
      DEFAULT_APPEARANCE_SELECTION.immersiveBackgroundStyle,
    );

    expect(light).toHaveAttribute("aria-checked", "true");
    expect(light).toHaveAttribute("tabindex", "0");
    expect(dark).toHaveAttribute("aria-checked", "false");
    expect(dark).toHaveAttribute("tabindex", "-1");
    expect(within(group).getAllByRole("radio")).toHaveLength(2);
    expect(region).toHaveTextContent("背景风格保存在本机，独立于主题选择，不是主题编辑");
    expect(region).toHaveTextContent("素白使用跟随封面的浅色背景；深邃使用跟随封面的深色背景。");
    expect(document.documentElement.dataset.immersiveBackgroundStyle).toBe("light");
    expect(document.documentElement.style.getPropertyValue("--player-background")).toBe(
      expected["--player-background"],
    );
  });

  it("selects with arrow, Home, End and Space keys using a roving tab stop", async () => {
    const responses = [
      selection("echo-square", "dark"),
      selection("echo-square", "light"),
      selection("echo-square", "dark"),
      selection("echo-square", "light"),
    ];
    let responseIndex = 0;
    mocks.setInvoke("set_immersive_background_style", () => responses[responseIndex++]);
    const { light, dark } = renderBackgroundSettings(selection("echo-square"));

    light.focus();
    fireEvent.keyDown(light, { key: "ArrowRight" });
    expect(dark).toHaveAttribute("aria-checked", "true");
    expect(dark).toHaveFocus();

    fireEvent.keyDown(dark, { key: "Home" });
    expect(light).toHaveAttribute("aria-checked", "true");
    expect(light).toHaveFocus();

    fireEvent.keyDown(light, { key: "End" });
    expect(dark).toHaveAttribute("aria-checked", "true");
    expect(dark).toHaveFocus();

    light.focus();
    fireEvent.keyDown(light, { key: " " });
    expect(light).toHaveAttribute("aria-checked", "true");
    expect(light).toHaveFocus();

    await waitFor(() => expect(backgroundSaveCalls()).toHaveLength(4));
    expect(backgroundSaveCalls().map(([, args]) => args)).toEqual([
      { style: "dark" },
      { style: "light" },
      { style: "dark" },
      { style: "light" },
    ]);
    expect(document.documentElement.dataset.echoTheme).toBe("echo-square");
    expect(invoke).not.toHaveBeenCalledWith("set_appearance_theme", expect.anything());
  });

  it("updates the document immediately, saves the typed command and preserves the theme", async () => {
    mocks.setInvoke("set_immersive_background_style", selection("echo-square", "dark"));
    const { light, dark } = renderBackgroundSettings(selection("echo-square"));
    const expected = expectedTokens("echo-square", "dark");

    fireEvent.click(dark);

    expect(dark).toHaveAttribute("aria-checked", "true");
    expect(light).toHaveAttribute("aria-checked", "false");
    expect(document.documentElement.dataset.echoTheme).toBe("echo-square");
    expect(document.documentElement.dataset.artworkKind).toBe("square");
    expect(document.documentElement.dataset.immersiveBackgroundStyle).toBe("dark");
    expect(document.documentElement.style.getPropertyValue("--player-background")).toBe(
      expected["--player-background"],
    );
    expect(document.documentElement.style.getPropertyValue("--player-on")).toBe(
      expected["--player-on"],
    );
    expect(document.documentElement.style.getPropertyValue("--workspace-background")).toBe(
      expected["--workspace-background"],
    );
    expect(invoke).toHaveBeenCalledWith("set_immersive_background_style", { style: "dark" });
    expect(invoke).not.toHaveBeenCalledWith("set_appearance_theme", expect.anything());
    expect(await screen.findByRole("status")).toHaveTextContent("沉浸背景已切换为深邃");
  });

  it("restores the confirmed background and document tokens when the latest save fails", async () => {
    mocks.setInvoke("set_immersive_background_style", new Error("read only"));
    const { light, dark } = renderBackgroundSettings(selection("echo-square", "dark"));
    const expected = expectedTokens("echo-square", "dark");

    fireEvent.click(light);
    expect(light).toHaveAttribute("aria-checked", "true");
    expect(document.documentElement.dataset.immersiveBackgroundStyle).toBe("light");

    expect(await screen.findByRole("alert")).toHaveTextContent("背景偏好保存失败，已恢复原设置");
    expect(dark).toHaveAttribute("aria-checked", "true");
    expect(light).toHaveAttribute("aria-checked", "false");
    expect(document.documentElement.dataset.echoTheme).toBe("echo-square");
    expect(document.documentElement.dataset.immersiveBackgroundStyle).toBe("dark");
    expect(document.documentElement.style.getPropertyValue("--player-background")).toBe(
      expected["--player-background"],
    );
  });

  it("keeps the latest user selection when an older background request fails later", async () => {
    const first = deferred<AppearanceSelection>();
    const second = deferred<AppearanceSelection>();
    const requests = [first, second];
    let requestIndex = 0;
    mocks.setInvoke("set_immersive_background_style", () => requests[requestIndex++].promise);
    const { light, dark } = renderBackgroundSettings();

    fireEvent.click(dark);
    fireEvent.click(light);
    expect(light).toHaveAttribute("aria-checked", "true");

    await act(async () => {
      second.resolve(selection("echo-vinyl", "light"));
      await second.promise;
    });
    expect(await screen.findByRole("status")).toHaveTextContent("沉浸背景已切换为素白");

    await act(async () => {
      first.reject(new Error("obsolete save failed"));
      await first.promise.catch(() => undefined);
    });

    expect(light).toHaveAttribute("aria-checked", "true");
    expect(dark).toHaveAttribute("aria-checked", "false");
    expect(document.documentElement.dataset.echoTheme).toBe("echo-vinyl");
    expect(document.documentElement.dataset.immersiveBackgroundStyle).toBe("light");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("沉浸背景已切换为素白");
  });

  it("restores square and dark through the same first-screen restore and Provider path", async () => {
    mocks.setInvoke("get_appearance_state", selection("echo-square", "dark"));

    const restored = await restoreAppearance();
    render(
      <AppearanceProvider initialAppearance={restored}>
        <SettingsView onClose={() => undefined} />
      </AppearanceProvider>,
    );

    const group = screen.getByRole("radiogroup", { name: "沉浸式播放器背景风格" });
    expect(restored.selection).toEqual(selection("echo-square", "dark"));
    expect(within(group).getByRole("radio", { name: "深邃" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    expect(document.documentElement.dataset.echoTheme).toBe("echo-square");
    expect(document.documentElement.dataset.artworkKind).toBe("square");
    expect(document.documentElement.dataset.immersiveBackgroundStyle).toBe("dark");
    expect(document.documentElement.style.getPropertyValue("--player-background")).toBe(
      expectedTokens("echo-square", "dark")["--player-background"],
    );
  });
});
