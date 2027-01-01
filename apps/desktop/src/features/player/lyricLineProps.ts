import type { LyricsLine } from "./useLyrics";

/** The props of one lyric row. The per-frame position never reaches a row. */
export interface LyricLineProps {
  readonly line: LyricsLine;
  readonly index: number;
  /** True for the row the playback position currently points at. */
  readonly current: boolean;
  /** Current row = 0; symmetric neighbouring rows = 1/2/3; every farther row = 4. */
  readonly distance: number;
}

/** Content, current membership and the bounded distance bucket are the only
 * visual inputs. Rows already in the 4+ bucket stay memoized across line moves. */
export function areLyricLinePropsEqual(left: LyricLineProps, right: LyricLineProps): boolean {
  return (
    left.index === right.index &&
    left.current === right.current &&
    left.distance === right.distance &&
    left.line.seconds === right.line.seconds &&
    left.line.text === right.line.text
  );
}
