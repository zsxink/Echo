import { act, waitFor, within } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import ReactDOM from "react-dom/client";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";

import { toastStore } from "./toast";
import { startDesktopApp } from "./startDesktopApp";
import type { AppearanceSelection } from "../ipc/ipc-types.generated";

const mocks = (
  globalThis as unknown as {
    __echoTest: { setInvoke(command: string, value: unknown): void };
  }
).__echoTest;

const mountedRoots: Root[] = [];
const containers: HTMLElement[] = [];

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((resolvePromise) => {
    resolve = resolvePromise;
  });
  return { promise, resolve };
}

function container(): HTMLElement {
  const element = document.createElement("div");
  document.body.append(element);
  containers.push(element);
  return element;
}

afterEach(async () => {
  for (const root of mountedRoots.splice(0)) {
    await act(async () => root.unmount());
  }
  for (const element of containers.splice(0)) element.remove();
  vi.restoreAllMocks();
});

describe("desktop appearance startup", () => {
  it("waits for a deferred appearance read and applies square before creating React", async () => {
    const appearance = deferred<AppearanceSelection>();
    mocks.setInvoke("get_appearance_state", appearance.promise);
    mocks.setInvoke("restore_playback_session", "paused");
    mocks.setInvoke("player_sync", null);
    document.documentElement.dataset.echoTheme = "coral";
    document.documentElement.dataset.artworkKind = "vinyl";
    const host = container();
    let themeAtRootCreation: string | undefined;
    let artworkAtRootCreation: string | undefined;
    const originalCreateRoot = ReactDOM.createRoot;
    const createRoot = vi.spyOn(ReactDOM, "createRoot").mockImplementation((root) => {
      themeAtRootCreation = document.documentElement.dataset.echoTheme;
      artworkAtRootCreation = document.documentElement.dataset.artworkKind;
      return originalCreateRoot(root);
    });

    let boot!: Promise<Root>;
    await act(async () => {
      boot = startDesktopApp(host);
      await Promise.resolve();
    });
    expect(host).toBeEmptyDOMElement();
    expect(createRoot).not.toHaveBeenCalled();
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("restore_playback_session", {}));

    await act(async () => {
      appearance.resolve({
        selectedThemeId: "echo-square",
        immersiveBackgroundStyle: "dark",
      });
      mountedRoots.push(await boot);
    });

    expect(themeAtRootCreation).toBe("echo-square");
    expect(artworkAtRootCreation).toBe("square");
    expect(document.documentElement.dataset.echoTheme).toBe("echo-square");
    expect(document.documentElement.dataset.colorScheme).toBe("light");
    expect(document.documentElement.dataset.immersiveBackgroundStyle).toBe("dark");
    expect(within(host).getByTestId("echo-shell")).toBeInTheDocument();
    expect(host.innerHTML).not.toContain("coral");
    expect(host.innerHTML).not.toContain("cobalt");
    expect(host.innerHTML).not.toContain("turquoise");
    createRoot.mockRestore();
  });

  it("falls back after a read failure and still opens the configured library", async () => {
    mocks.setInvoke("get_appearance_state", new Error("state unavailable"));
    mocks.setInvoke("restore_playback_session", "paused");
    mocks.setInvoke("player_sync", null);
    mocks.setInvoke("library_status", {
      configured: true,
      readOnly: false,
      unavailable: false,
      scanning: false,
      activeRoot: "root-1",
    });
    mocks.setInvoke("all_songs", { items: [], isLast: true, nextCursor: null });
    mocks.setInvoke("playlists", []);
    mocks.setInvoke("library_counts", {
      all: 0,
      recent: 0,
      favorites: 0,
      artists: 0,
      albums: 0,
    });
    const host = container();

    await act(async () => {
      mountedRoots.push(await startDesktopApp(host));
    });

    expect(await within(host).findByTestId("workspace")).toBeInTheDocument();
    expect(document.documentElement.dataset.echoTheme).toBe("echo-vinyl");
    expect(document.documentElement.dataset.colorScheme).toBe("light");
    expect(document.documentElement.dataset.artworkKind).toBe("vinyl");
    expect(document.documentElement.dataset.immersiveBackgroundStyle).toBe("light");
    expect(toastStore.get()?.message).toBe("外观读取失败，已恢复黑胶沉浸与素白背景");
    expect(toastStore.get()?.error).toBe(true);
  });
});
