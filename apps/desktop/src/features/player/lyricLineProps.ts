import type { LyricsLine } from "./useLyrics";

/** The props of one lyric row.
 *
 * The row knows three things: the line it shows, its position in the list and
 * whether it is the line the playback position points at. Nothing else — the
 * per-frame position never reaches a row (design §2.2). */
export interface LyricLineProps {
  readonly line: LyricsLine;
  readonly index: number;
  /** True for the row the playback position currently points at. */
  readonly current: boolean;
}

/** The memo comparator of a lyric row.
 *
 * Only the line's content and its membership matter: a position that advances
 * inside the same line leaves every row's props untouched, so React bails out
 * and only the two rows whose membership changed re-render. */
export function areLyricLinePropsEqual(left: LyricLineProps, right: LyricLineProps): boolean {
  return (
    left.index === right.index &&
    left.current === right.current &&
    left.line.seconds === right.line.seconds &&
    left.line.text === right.line.text
  );
}
