import React from "react";
import ReactDOM from "react-dom/client";
import { App } from "./app/App";
import { applyPlatform } from "./app/platform";
import { bridge } from "./bridge";
import { error as logError } from "./logging/log";
import { startPlayerEvents } from "./player/playerStore";
import { startLibraryEvents } from "./features/library";
// Explicit visual cascade: generated prototype declarations first, then the
// data-heavy effects panel, cover-derived variables, live-state supplements and
// compatibility for the production immersive host's current DOM structure.
import "./styles/tokens.css";
import "./styles/selection.css";
import "./styles/shell.css";
import "./styles/library.css";
import "./styles/player.css";
import "./styles/responsive.css";
import "./styles/effects.css";
import "./styles/artwork.css";
import "./styles/app-extras.css";
import "./styles/live-host.css";

const root = document.getElementById("root");
if (!root) {
  throw new Error("Echo: #root element is missing from index.html");
}

// The restore command publishes the initial authoritative snapshot. `listen`
// is asynchronous, so restoring concurrently can lose that one event and
// leave the paused bar/lyrics at zero until the user presses Play. Register the
// listener first, then request restore; a subscription failure still permits a
// safe, silent restore rather than blocking startup.
void (async () => {
  try {
    await startPlayerEvents();
  } catch {
    logError("Playback event registration failed", "player-startup");
  } finally {
    await bridge.call("restore_playback_session", {}).catch(() => undefined);
  }
})();

// Cross-window catalog changes (e.g. a favorite toggled in the notch player)
// arrive as an event; this window re-reads its own authoritative views.
startLibraryEvents();

// `applyPlatform()` publishes the single platform attribute consumed by the
// generated shell/responsive safe-area rules. Windows uses self-drawn caption
// buttons; macOS keeps native traffic lights. The WebView inset is 18px on both
// desktop platforms, while the generated CSS owns all layout and control sizes.
declare global {
  interface Window {
    // Tauri v2 injects this on every IPC-capable WebView.
    readonly __TAURI_INTERNALS__?: Record<string, unknown>;
  }
}
const platform = applyPlatform();
if (window.__TAURI_INTERNALS__) {
  // Keep the WebView drag strip aligned with the generated platform safe areas.
  if (platform === "macos" || platform === "windows") {
    document.documentElement.style.setProperty("--titlebar-inset", "18px");
  }
}

ReactDOM.createRoot(root).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
