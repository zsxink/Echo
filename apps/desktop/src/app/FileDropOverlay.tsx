/**
 * Window-level file-drop feedback (issue #117 / D1).
 *
 * Pure presentation: the shell owns absolute paths and emits only a boolean
 * hover state plus a readable rejection message. This component never
 * registers with `useOverlay`, so Escape keeps closing real overlays layer by
 * layer; `pointer-events: none` keeps the titlebar drag strip, the Windows
 * caption buttons and every existing popover hittable underneath the hint.
 *
 * The visual state is a React render decision, not an animation: under
 * `prefers-reduced-motion` the stylesheet drops the transition while the
 * appear/disappear states still change.
 */

import { useEffect, useState } from "react";

import { subscribeScoped } from "../bridge";
import { FILE_DROP_REJECTION_EVENT, FILE_DROP_STATE_EVENT } from "../ipc/ipc-types.generated";
import { error as logError } from "../logging/log";
import { notify } from "./toast";

interface FileDropStatePayload {
  readonly active: boolean;
}

interface FileDropRejectionPayload {
  readonly message: string;
}

export function FileDropOverlay() {
  const [active, setActive] = useState(false);

  useEffect(() => {
    const stopState = subscribeScoped<FileDropStatePayload>(
      FILE_DROP_STATE_EVENT,
      (state) => setActive(state.active === true),
      () => logError("failed to subscribe to file-drop state", "file-drop"),
    );
    const stopRejection = subscribeScoped<FileDropRejectionPayload>(
      FILE_DROP_REJECTION_EVENT,
      (rejection) => notify({ message: rejection.message, error: true }),
      () => logError("failed to subscribe to file-drop rejection", "file-drop"),
    );
    return () => {
      stopState();
      stopRejection();
    };
  }, []);

  if (!active) return null;
  return (
    <div
      className="file-drop-overlay"
      role="status"
      aria-label="松手即播放"
      data-testid="file-drop-overlay"
      style={{ pointerEvents: "none" }}
    >
      <div className="file-drop-overlay-card">
        <span className="file-drop-overlay-label">松手即播放</span>
        <span className="file-drop-overlay-sub">仅播放支持的音频文件</span>
      </div>
    </div>
  );
}
