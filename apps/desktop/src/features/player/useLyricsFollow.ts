import { useCallback, useState } from "react";

/**
 * Timerless lyric-follow state. Reader input holds the current scroll position;
 * the synchronization layer calls `resumeAtBoundary` only for a new current
 * line, new lyrics identity or a track change. Scroll events are deliberately
 * absent because programmatic alignment emits them too.
 */
export interface LyricsFollow {
  readonly autoScroll: boolean;
  readonly holdReaderPosition: () => void;
  readonly resumeAtBoundary: () => void;
}

export function useLyricsFollow(): LyricsFollow {
  const [readerHeld, setReaderHeld] = useState(false);
  const holdReaderPosition = useCallback(() => setReaderHeld(true), []);
  const resumeAtBoundary = useCallback(() => setReaderHeld(false), []);
  return { autoScroll: !readerHeld, holdReaderPosition, resumeAtBoundary };
}
