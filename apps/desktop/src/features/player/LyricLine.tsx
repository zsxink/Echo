import { memo } from "react";

import { bridge } from "../../bridge";
import { areLyricLinePropsEqual, type LyricLineProps } from "./lyricLineProps";

/**
 * One timed lyric line.
 *
 * The row is memoized: the playback position never reaches it, only the
 * *membership* does. A position that advances inside the same line therefore
 * re-renders nothing, and a line change re-renders exactly the two rows whose
 * membership flipped (design §2.2).
 */
function LyricLineView({ line, index, current }: LyricLineProps) {
  return (
    <button
      type="button"
      className={["lyric-line", current ? "is-current" : ""].filter(Boolean).join(" ")}
      data-line-idx={index}
      aria-current={current ? "true" : undefined}
      onClick={() => bridge.fireAndForget("seek", { position: line.seconds })}
    >
      {line.text}
    </button>
  );
}

export const LyricLine = memo(LyricLineView, areLyricLinePropsEqual);
