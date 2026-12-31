/** Only this control subscribes to the position within the main player bar. */
import type { CSSProperties } from "react";
import { usePlaybackProgress } from "../../player/usePlaybackProgress";
import { formatDuration } from "../library";

export function PlayerProgress({
  duration,
  disabled,
}: {
  readonly duration: number;
  readonly disabled: boolean;
}) {
  const { fillRef, position, seek } = usePlaybackProgress(duration);
  const ratio = duration > 0 ? Math.max(0, Math.min(position / duration, 1)) : 0;

  return (
    <div
      className="progress-line"
      id="progress-line"
      title="播放进度"
      style={{ "--play-progress": `${ratio * 100}%` } as CSSProperties}
    >
      <span className="progress-track" aria-hidden="true" />
      <span
        className="progress-fill"
        aria-hidden="true"
        ref={fillRef}
        style={{ "--play-progress": ratio } as CSSProperties}
      />
      <span className="progress-thumb-dot" aria-hidden="true" />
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
          seek(target);
        }}
        onChange={(event) => seek(Number(event.target.value))}
      />
    </div>
  );
}
