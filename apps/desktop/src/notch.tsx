/**
 * Renderer entry for the macOS notch player window.
 *
 * Deliberately separate from `main.tsx`: this window has no shell, no library
 * views and no settings. It only needs the authoritative transport snapshot.
 * The native collapsed strip stays visible until this renderer is ready.
 *
 * Styling: `tokens.css` supplies the app tokens and reset; `notch.css` is
 * generated from `docs/prototype/echo-macos-notch-player.html` and must not be
 * hand-edited (see `scripts/extract-prototype-css.mjs`).
 */

import React from "react";
import ReactDOM from "react-dom/client";

import { bridge, subscribe } from "./bridge";
import { PLAYER_SNAPSHOT_EVENT, type UiPlayerSnapshot } from "./ipc/ipc-types.generated";
import { playerStore } from "./player/playerStore";
import { startLibraryEvents } from "./features/library";
import { NotchPlayer } from "./features/notch/NotchPlayer";

import "./styles/tokens.css";
import "./styles/selection.css";
import "./styles/notch.css";

const root = document.getElementById("root");
if (!root) {
  throw new Error("Echo: #root element is missing from notch.html");
}

// No queue/effects catch-up: this panel never displays either. The resize
// handshake replays the current snapshot even when the transport is paused.
void subscribe<UiPlayerSnapshot>(PLAYER_SNAPSHOT_EVENT, (frame) => playerStore.publish(frame))
  .then(() => {
    startLibraryEvents();
    ReactDOM.createRoot(root).render(
      <React.StrictMode>
        <NotchPlayer openOnMount />
      </React.StrictMode>,
    );
  })
  .catch(() => bridge.fireAndForget("notch_player_set_expanded", { expanded: false }));
