import { act, renderHook, waitFor } from "@testing-library/react";
import { listen } from "@tauri-apps/api/event";
import type { PropsWithChildren } from "react";
import { describe, expect, it, vi } from "vitest";

import { toastStore } from "../../../app/toast";
import {
  APPEARANCE_CHANGED_EVENT,
  type AppearanceSelection,
} from "../../../ipc/ipc-types.generated";
import { AppearanceProvider } from "./AppearanceProvider";
import { useAppearance } from "./appearanceContext";
import { resolveAppearance } from "./appearance";

const mocks = (
  globalThis as unknown as {
    __echoTest: {
      setInvoke(command: string, value: unknown): void;
      emit(event: string, payload: unknown): void;
    };
  }
).__echoTest;

function selection(
  selectedThemeId: AppearanceSelection["selectedThemeId"] = "echo-vinyl",
  immersiveBackgroundStyle: AppearanceSelection["immersiveBackgroundStyle"] = "light",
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

function renderAppearance(initial = selection()) {
  const wrapper = ({ children }: PropsWithChildren) => (
    <AppearanceProvider initialAppearance={resolveAppearance(initial)}>
      {children}
    </AppearanceProvider>
  );
  return renderHook(() => useAppearance(), { wrapper });
}

describe("AppearanceProvider", () => {
  it("owns the document definition and accepts authoritative events", async () => {
    const { result } = renderAppearance();

    act(() => mocks.emit(APPEARANCE_CHANGED_EVENT, selection("echo-square", "dark")));

    expect(result.current.selectedThemeId).toBe("echo-square");
    expect(result.current.theme.immersive.artwork.kind).toBe("square");
    expect(result.current.immersiveBackgroundStyle).toBe("dark");
    expect(document.documentElement.dataset.echoTheme).toBe("echo-square");
    expect(document.documentElement.dataset.artworkKind).toBe("square");
    expect(document.documentElement.dataset.immersiveBackgroundStyle).toBe("dark");
  });

  it("releases the appearance subscription on unmount", async () => {
    const listenMock = vi.mocked(listen);
    const originalListen = listenMock.getMockImplementation()!;
    let activeAppearanceSubscriptions = 0;
    listenMock.mockImplementation((async (event: string, handler: () => void) => {
      const stop = await originalListen(event, handler);
      if (event !== APPEARANCE_CHANGED_EVENT) return stop;
      activeAppearanceSubscriptions += 1;
      return () => {
        activeAppearanceSubscriptions -= 1;
        stop();
      };
    }) as unknown as typeof listen);

    try {
      const view = renderAppearance();
      await waitFor(() => expect(activeAppearanceSubscriptions).toBe(1));
      view.unmount();
      await waitFor(() => expect(activeAppearanceSubscriptions).toBe(0));
    } finally {
      listenMock.mockImplementation(originalListen);
    }
  });

  it("previews immediately and restores the confirmed theme after a save failure", async () => {
    mocks.setInvoke("set_appearance_theme", new Error("disk full"));
    const { result } = renderAppearance(selection("echo-square", "dark"));
    let saved!: Promise<boolean>;

    act(() => {
      saved = result.current.selectTheme("echo-vinyl");
    });
    expect(result.current.selectedThemeId).toBe("echo-vinyl");
    expect(document.documentElement.dataset.artworkKind).toBe("vinyl");

    await act(async () => expect(await saved).toBe(false));
    expect(result.current.selectedThemeId).toBe("echo-square");
    expect(result.current.immersiveBackgroundStyle).toBe("dark");
    expect(document.documentElement.dataset.artworkKind).toBe("square");
    expect(toastStore.get()?.message).toBe("主题保存失败，已恢复原主题");
    expect(toastStore.get()?.error).toBe(true);
  });

  it("keeps a confirmed theme when only the background save fails", async () => {
    mocks.setInvoke("set_appearance_theme", selection("echo-square", "light"));
    mocks.setInvoke("set_immersive_background_style", new Error("read only"));
    const { result } = renderAppearance();
    await act(async () => expect(await result.current.selectTheme("echo-square")).toBe(true));

    let saved!: Promise<boolean>;
    act(() => {
      saved = result.current.setImmersiveBackgroundStyle("dark");
    });
    expect(result.current.immersiveBackgroundStyle).toBe("dark");
    await act(async () => expect(await saved).toBe(false));

    expect(result.current.selectedThemeId).toBe("echo-square");
    expect(result.current.immersiveBackgroundStyle).toBe("light");
    expect(toastStore.get()?.message).toBe("背景偏好保存失败，已恢复原设置");
  });

  it("lets only the latest rapid theme request confirm the selection", async () => {
    const first = deferred<AppearanceSelection>();
    const second = deferred<AppearanceSelection>();
    const requests = [first, second];
    let requestIndex = 0;
    mocks.setInvoke("set_appearance_theme", () => requests[requestIndex++].promise);
    const { result } = renderAppearance();
    let firstSave!: Promise<boolean>;
    let secondSave!: Promise<boolean>;

    act(() => {
      firstSave = result.current.selectTheme("echo-square");
      secondSave = result.current.selectTheme("echo-vinyl");
    });
    expect(result.current.selectedThemeId).toBe("echo-vinyl");

    await act(async () => {
      second.resolve(selection("echo-vinyl", "light"));
      expect(await secondSave).toBe(true);
    });
    act(() => mocks.emit(APPEARANCE_CHANGED_EVENT, selection("echo-square", "light")));
    expect(result.current.selectedThemeId).toBe("echo-vinyl");

    await act(async () => {
      first.resolve(selection("echo-square", "light"));
      expect(await firstSave).toBe(false);
    });
    expect(result.current.selectedThemeId).toBe("echo-vinyl");
    expect(document.documentElement.dataset.echoTheme).toBe("echo-vinyl");
    expect(document.documentElement.dataset.artworkKind).toBe("vinyl");
  });

  it("rejects a late event from a request that completed before the latest request", async () => {
    mocks.setInvoke("set_appearance_theme", selection("echo-square", "light"));
    const { result } = renderAppearance();
    await act(async () => expect(await result.current.selectTheme("echo-square")).toBe(true));

    const latest = deferred<AppearanceSelection>();
    mocks.setInvoke("set_appearance_theme", () => latest.promise);
    let latestSave!: Promise<boolean>;
    act(() => {
      latestSave = result.current.selectTheme("echo-vinyl");
    });
    await act(async () => {
      latest.resolve(selection("echo-vinyl", "light"));
      expect(await latestSave).toBe(true);
    });

    act(() => mocks.emit(APPEARANCE_CHANGED_EVENT, selection("echo-square", "light")));
    expect(result.current.selectedThemeId).toBe("echo-vinyl");
    expect(document.documentElement.dataset.artworkKind).toBe("vinyl");
  });

  it("ignores an obsolete background event without blocking a newer theme", async () => {
    const firstBackground = deferred<AppearanceSelection>();
    const secondBackground = deferred<AppearanceSelection>();
    const backgrounds = [firstBackground, secondBackground];
    let backgroundIndex = 0;
    mocks.setInvoke("set_immersive_background_style", () => backgrounds[backgroundIndex++].promise);
    mocks.setInvoke("set_appearance_theme", selection("echo-square", "light"));
    const { result } = renderAppearance();
    let firstSave!: Promise<boolean>;
    let secondSave!: Promise<boolean>;

    act(() => {
      firstSave = result.current.setImmersiveBackgroundStyle("dark");
      secondSave = result.current.setImmersiveBackgroundStyle("light");
    });
    await act(async () => {
      secondBackground.resolve(selection("echo-vinyl", "light"));
      expect(await secondSave).toBe(true);
      expect(await result.current.selectTheme("echo-square")).toBe(true);
    });

    act(() => mocks.emit(APPEARANCE_CHANGED_EVENT, selection("echo-vinyl", "dark")));
    expect(result.current.selectedThemeId).toBe("echo-square");
    expect(result.current.immersiveBackgroundStyle).toBe("light");

    await act(async () => {
      firstBackground.resolve(selection("echo-vinyl", "dark"));
      expect(await firstSave).toBe(false);
    });
    expect(result.current.selectedThemeId).toBe("echo-square");
    expect(result.current.immersiveBackgroundStyle).toBe("light");
  });
});
