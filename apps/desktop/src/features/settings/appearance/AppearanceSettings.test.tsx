import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ToastView } from "../../../app/ToastView";
import type { AppearanceSelection } from "../../../ipc/ipc-types.generated";
import { calculateThemeTokens } from "../../../styles/themeTokens";
import { SettingsView } from "../SettingsView";
import { resolveBuiltInTheme } from "../themes";
import { AppearanceProvider } from "./AppearanceProvider";
import { resolveAppearance } from "./appearance";

const mocks = (
  globalThis as unknown as {
    __echoTest: {
      setInvoke(command: string, value: unknown): void;
    };
  }
).__echoTest;

function selection(
  selectedThemeId: AppearanceSelection["selectedThemeId"] = "echo-vinyl",
): AppearanceSelection {
  return { selectedThemeId, immersiveBackgroundStyle: "light" };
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

function renderAppearanceSettings(initial = selection()) {
  render(
    <AppearanceProvider initialAppearance={resolveAppearance(initial)}>
      <SettingsView onClose={() => undefined} />
      <ToastView />
    </AppearanceProvider>,
  );
  const tab = screen.getByRole("tab", { name: "外观" });
  fireEvent.click(tab);
  const panel = screen.getByRole("tabpanel", { name: "外观" });
  return {
    tab,
    panel,
    vinyl: within(panel).getByRole("radio", { name: /黑胶沉浸/ }),
    square: within(panel).getByRole("radio", { name: /方寸律动/ }),
  };
}

function themeSaveCalls() {
  return vi.mocked(invoke).mock.calls.filter(([command]) => command === "set_appearance_theme");
}

async function settle(
  request: ReturnType<typeof deferred<AppearanceSelection>>,
  outcome: "resolve" | "reject",
) {
  await act(async () => {
    if (outcome === "resolve") request.resolve(selection("echo-square"));
    else request.reject(new Error("obsolete save failed"));
    await request.promise.catch(() => undefined);
  });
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

describe("AppearanceSettings", () => {
  it("renders only the two registered theme choices without theme editing operations", async () => {
    const { tab, panel, vinyl, square } = renderAppearanceSettings();

    expect(within(panel).getAllByRole("radio")).toHaveLength(2);
    expect(vinyl).toHaveAttribute("aria-checked", "true");
    expect(vinyl).toHaveAttribute("tabindex", "0");
    expect(square).toHaveAttribute("aria-checked", "false");
    expect(square).toHaveAttribute("tabindex", "-1");
    expect(vinyl).toHaveTextContent("当前主题");
    expect(tab).toHaveAttribute("aria-controls", panel.id);
    expect(panel).toHaveAttribute("aria-labelledby", tab.id);
    expect(panel.querySelector(".theme-mini-vinyl")).toBeInTheDocument();
    expect(panel.querySelector(".theme-mini-square")).toHaveStyle({ borderRadius: "24px" });

    for (const operation of ["新建", "编辑", "复制", "重命名", "删除", "导入", "导出"]) {
      expect(
        within(panel).queryByRole("button", { name: new RegExp(operation) }),
      ).not.toBeInTheDocument();
      expect(
        within(panel).queryByRole("radio", { name: new RegExp(operation) }),
      ).not.toBeInTheDocument();
    }
    await act(async () => {
      await Promise.resolve();
    });
  });

  it("selects cards with arrow, Home, End, Enter and Space keys", async () => {
    const responses = [
      selection("echo-square"),
      selection("echo-vinyl"),
      selection("echo-square"),
      selection("echo-vinyl"),
      selection("echo-square"),
      selection("echo-vinyl"),
    ];
    let responseIndex = 0;
    mocks.setInvoke("set_appearance_theme", () => {
      const response = responses[responseIndex];
      responseIndex += 1;
      if (!response) throw new Error("Unexpected theme save");
      return response;
    });
    const { vinyl, square } = renderAppearanceSettings();

    vinyl.focus();
    fireEvent.keyDown(vinyl, { key: "ArrowRight" });
    expect(square).toHaveAttribute("aria-checked", "true");
    expect(square).toHaveFocus();

    fireEvent.keyDown(square, { key: "ArrowLeft" });
    expect(vinyl).toHaveAttribute("aria-checked", "true");
    expect(vinyl).toHaveFocus();

    fireEvent.keyDown(vinyl, { key: "End" });
    expect(square).toHaveAttribute("aria-checked", "true");
    expect(square).toHaveFocus();

    fireEvent.keyDown(square, { key: "Home" });
    expect(vinyl).toHaveAttribute("aria-checked", "true");
    expect(vinyl).toHaveFocus();

    square.focus();
    fireEvent.keyDown(square, { key: "Enter" });
    expect(square).toHaveAttribute("aria-checked", "true");

    vinyl.focus();
    fireEvent.keyDown(vinyl, { key: " " });
    expect(vinyl).toHaveAttribute("aria-checked", "true");

    await waitFor(() => expect(themeSaveCalls()).toHaveLength(6));
    expect(themeSaveCalls().map(([, args]) => args)).toEqual([
      { themeId: "echo-square" },
      { themeId: "echo-vinyl" },
      { themeId: "echo-square" },
      { themeId: "echo-vinyl" },
      { themeId: "echo-square" },
      { themeId: "echo-vinyl" },
    ]);
  });

  it("previews immediately with shared calculated tokens and demonstrates square playback sizes", async () => {
    mocks.setInvoke("set_appearance_theme", selection("echo-square"));
    const { panel, vinyl, square } = renderAppearanceSettings();
    const expected = calculateThemeTokens(resolveBuiltInTheme("echo-square"), "light");

    fireEvent.click(square);

    expect(square).toHaveAttribute("aria-checked", "true");
    expect(vinyl).toHaveAttribute("aria-checked", "false");
    expect(document.documentElement.dataset.echoTheme).toBe("echo-square");
    expect(document.documentElement.dataset.artworkKind).toBe("square");
    expect(document.documentElement.style.getPropertyValue("--player-background")).toBe(
      expected["--player-background"],
    );
    expect(square.style.getPropertyValue("--player-background")).toBe(
      expected["--player-background"],
    );
    expect(square.style.getPropertyValue("--preview-art-end")).toBe(
      expected["--player-accent-strong"],
    );
    expect(square).toHaveAttribute("data-preview-playing", "false");
    expect(square).toHaveTextContent("暂停/停止 · 82%");

    fireEvent.click(within(panel).getByRole("button", { name: "预览播放态" }));

    expect(square).toHaveAttribute("data-preview-playing", "true");
    expect(square).toHaveTextContent("播放中 · 100%");
    expect(await screen.findByRole("status")).toHaveTextContent("已切换为方寸律动");
  });

  it.each(["resolve", "reject"] as const)(
    "keeps the latest successful card selection when an older save later %ss",
    async (olderOutcome) => {
      const first = deferred<AppearanceSelection>();
      const second = deferred<AppearanceSelection>();
      const requests = [first, second];
      let requestIndex = 0;
      mocks.setInvoke("set_appearance_theme", () => {
        const request = requests[requestIndex];
        requestIndex += 1;
        if (!request) throw new Error("Unexpected theme save");
        return request.promise;
      });
      const { vinyl, square } = renderAppearanceSettings();

      fireEvent.click(square);
      fireEvent.click(vinyl);
      expect(vinyl).toHaveAttribute("aria-checked", "true");

      await act(async () => {
        second.resolve(selection("echo-vinyl"));
        await second.promise;
      });
      expect(await screen.findByRole("status")).toHaveTextContent("已切换为黑胶沉浸");

      await settle(first, olderOutcome);

      expect(vinyl).toHaveAttribute("aria-checked", "true");
      expect(square).toHaveAttribute("aria-checked", "false");
      expect(document.documentElement.dataset.echoTheme).toBe("echo-vinyl");
      expect(document.documentElement.dataset.artworkKind).toBe("vinyl");
      expect(screen.queryByRole("alert")).not.toBeInTheDocument();
      expect(screen.getByRole("status")).toHaveTextContent("已切换为黑胶沉浸");
    },
  );

  it("rolls back the latest failed card save and ignores a later older completion", async () => {
    const first = deferred<AppearanceSelection>();
    const second = deferred<AppearanceSelection>();
    const requests = [first, second];
    let requestIndex = 0;
    mocks.setInvoke("set_appearance_theme", () => {
      const request = requests[requestIndex];
      requestIndex += 1;
      if (!request) throw new Error("Unexpected theme save");
      return request.promise;
    });
    const { panel, vinyl, square } = renderAppearanceSettings(selection("echo-square"));

    fireEvent.click(vinyl);
    fireEvent.click(square);
    expect(square).toHaveAttribute("aria-checked", "true");

    await act(async () => {
      second.reject(new Error("latest save failed"));
      await second.promise.catch(() => undefined);
    });

    expect(await screen.findByRole("alert")).toHaveTextContent("主题保存失败，已恢复原主题");
    expect(square).toHaveAttribute("aria-checked", "true");
    expect(vinyl).toHaveAttribute("aria-checked", "false");
    expect(document.documentElement.dataset.echoTheme).toBe("echo-square");
    expect(screen.getByRole("dialog", { name: "设置" })).toBeInTheDocument();
    expect(within(panel).getByRole("button", { name: "预览播放态" })).toBeEnabled();

    await act(async () => {
      first.resolve(selection("echo-vinyl"));
      await first.promise;
    });

    expect(square).toHaveAttribute("aria-checked", "true");
    expect(document.documentElement.dataset.echoTheme).toBe("echo-square");
    expect(screen.getByRole("alert")).toHaveTextContent("主题保存失败，已恢复原主题");
  });
});
