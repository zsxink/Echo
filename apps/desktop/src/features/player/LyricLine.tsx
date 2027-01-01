import { memo } from "react";

import { bridge } from "../../bridge";
import { areLyricLinePropsEqual, type LyricLineProps } from "./lyricLineProps";

/**
 * One timed lyric line.
 *
 * The row is memoized: the playback position never reaches it, only the
 * membership and bounded distance bucket do. A position that advances inside
 * the same line therefore re-renders nothing, and a line change leaves every
 * unrelated row memoized (design §2.2). The fill controller owns only the
 * hidden visual span's children; the button keeps the whole-row accessible name.
 */
function LyricLineView({ line, index, current, distance }: LyricLineProps) {
  return (
    <button
      type="button"
      className={["lyric-line", current ? "is-current" : ""].filter(Boolean).join(" ")}
      data-line-idx={index}
      data-lyric-distance={distance}
      aria-label={line.text}
      aria-current={current ? "true" : undefined}
      onClick={() => bridge.fireAndForget("seek", { position: line.seconds })}
    >
      <span className="lyric-text" aria-hidden="true">
        {line.text}
      </span>
    </button>
  );
}

export const LyricLine = memo(LyricLineView, areLyricLinePropsEqual);
