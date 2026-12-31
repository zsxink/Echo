import React from "react";
import ReactDOM from "react-dom/client";
import type { Root } from "react-dom/client";

import { App } from "./App";
import { applyPlatform } from "./platform";
import { bridge } from "../bridge";
import { applyAppearanceToDocument, restoreAppearance } from "../features/settings/appearance";
import { startLibraryEvents } from "../features/library";
import { error as logError } from "../logging/log";
import { startPlayerEvents } from "../player/playerStore";

function startPlaybackRecovery(): void {
  void (async () => {
    try {
      await startPlayerEvents();
    } catch {
      logError("Playback event registration failed", "player-startup");
    } finally {
      await bridge.call("restore_playback_session", {}).catch(() => undefined);
    }
  })();
}

function applyWindowPlatform(): void {
  const platform = applyPlatform();
  if (window.__TAURI_INTERNALS__ && (platform === "macos" || platform === "windows")) {
    document.documentElement.style.setProperty("--titlebar-inset", "18px");
  }
}

export async function startDesktopApp(root: HTMLElement): Promise<Root> {
  startPlaybackRecovery();
  const appearancePromise = restoreAppearance();

  startLibraryEvents();
  applyWindowPlatform();

  const appearance = await appearancePromise;
  applyAppearanceToDocument(appearance);

  const reactRoot = ReactDOM.createRoot(root);
  reactRoot.render(
    <React.StrictMode>
      <App initialAppearance={appearance} />
    </React.StrictMode>,
  );
  return reactRoot;
}
