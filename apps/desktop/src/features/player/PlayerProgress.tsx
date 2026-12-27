/** Playback progress input; frame-rate updates stay isolated from the full bar. */

import { useEffect, useRef, useState } from "react";

import { bridge } from "../../bridge";
import { positionTicker } from "../../player/positionTicker";
import { usePlayerPosition } from "../../player/playerStore";
import { formatDuration } from "../library";

/** How close the authoritative position must come to the dragged one before
 *  the control hands the thumb back to the anchor. */
const SEEK_CONFIRMATION_SECONDS = 0.5;
/** How long a drag may keep the thumb before the anchor takes it back — a
 *  rejected seek never confirms, and the control must not keep a value the
 *  server never accepted. */
const SEEK_CONFIRMATION_TIMEOUT_MS = 1200;

export function PlayerProgress({
  duration,
  disabled,
}: {
  readonly duration: number;
  readonly disabled: boolean;
}) {
  // The anchor arrives at the publish rate (10 Hz). The frame-rate value never
  // reaches React: the ticker writes the fill's custom property straight onto
  // the element, so the component renders at the publish rate, never per frame.
  const anchor = usePlayerPosition() ?? 0;
  // A drag owns the thumb until the authoritative position confirms the seek.
  // The anchor arrives up to 100 ms later, and writing it mid-drag would snap
  // the thumb back to the pre-seek position.
  const [dragPosition, setDragPosition] = useState<number | null>(null);
  const position = dragPosition ?? anchor;

  const fillRef = useRef<HTMLSpanElement>(null);
  // The shell's effective duration can arrive after the first frames (a
  // restored track learns it from the library detail), so the ticker reads it
  // through a getter instead of capturing it at subscription time.
  const durationRef = useRef(duration);
  durationRef.current = duration;

  useEffect(() => {
    const fill = fillRef.current;
    if (!fill) return;
    return positionTicker.subscribeElement(fill, () => durationRef.current);
  }, []);

  useEffect(() => {
    if (dragPosition === null) return;
    if (Math.abs(anchor - dragPosition) <= SEEK_CONFIRMATION_SECONDS) {
      setDragPosition(null);
      return;
    }
    const timer = window.setTimeout(() => setDragPosition(null), SEEK_CONFIRMATION_TIMEOUT_MS);
    return () => window.clearTimeout(timer);
  }, [anchor, dragPosition]);

  return (
    <div className="progress-line" id="progress-line">
      <span className="progress-fill" aria-hidden="true" ref={fillRef} />
      <input
        className="progress"
        id="progress"
        type="range"
        role="slider"
        aria-label="播放进度"
        aria-valuetext={`${formatDuration(position)} / ${formatDuration(duration)}`}
        min={0}
        max={duration || 0}
        step="any"
        value={position}
        disabled={disabled || duration <= 0}
        onKeyDown={(event) => {
          const delta =
            event.key === "ArrowRight" || event.key === "ArrowUp"
              ? 5
              : event.key === "ArrowLeft" || event.key === "ArrowDown"
                ? -5
                : null;
          const target =
            event.key === "Home"
              ? 0
              : event.key === "End"
                ? duration
                : delta !== null
                  ? Math.max(0, Math.min(duration, position + delta))
                  : null;
          if (target === null) return;
          event.preventDefault();
          bridge.fireAndForget("seek", { position: target });
        }}
        onChange={(event) => {
          const next = Number(event.target.value);
          setDragPosition(next);
          bridge.fireAndForget("seek", { position: next });
        }}
      />
    </div>
  );
}
