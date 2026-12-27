import { useEffect, useRef, useState } from "react";

import { positionTicker } from "../../player/positionTicker";
import type { LyricsLine, SongLyrics } from "./useLyrics";

/**
 * The current lyric line, without a per-frame render.
 *
 * The ticker pushes the frame-rate position; this layer keeps it out of React
 * state and only writes state when the **index** actually changes. The lyrics
 * column therefore receives an index, never a position, and a position that
 * advances inside the same line re-renders nothing (design §2.2).
 *
 * A seek made while paused is published by the ticker as well — the anchor
 * changes without a frame ever running — so the current line still follows it.
 */
export function useCurrentLyricLine(lyrics: SongLyrics | null): number {
  const [current, setCurrent] = useState(-1);
  const currentRef = useRef(-1);

  useEffect(() => {
    const update = (position: number | null) => {
      const next =
        position !== null && lyrics?.timed ? findCurrentLine(lyrics.lines, position) : -1;
      if (next === currentRef.current) return;
      currentRef.current = next;
      setCurrent(next);
    };
    // Adopt the anchor right away: the lyrics may arrive after the position
    // did, and a paused track has no frame to wait for.
    update(positionTicker.position());
    return positionTicker.subscribePosition(update);
  }, [lyrics]);

  return current;
}

/**
 * Binary-search for the current line index given a sorted (by seconds) line
 * list and the current playback position. Returns the index of the last line
 * whose `seconds <= position`, or -1 if position precedes every line. The LRC
 * parser (task 4.5) pre-sorts timestamps, so the UI only needs a linear search.
 */
export function findCurrentLine(lines: readonly LyricsLine[], position: number): number {
  let lo = 0;
  let hi = lines.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (lines[mid].seconds <= position) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  return lo > 0 ? lo - 1 : -1;
}
