/** Only this control subscribes to the position within the main player bar. */
import { bridge } from "../../bridge";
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
        onChange={(event) => seek(Number(event.target.value))}
      />
      <span
        className="progress-thumb"
        aria-hidden="true"
        style={{ transform: `translateX(${ratio * 100}%)` }}
      />
    </div>
  );
}
