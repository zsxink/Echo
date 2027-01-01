import { useLayoutEffect } from "react";

import type { LyricFillMode } from "../settings";
import { LyricsColumn } from "./LyricsColumn";
import { useCurrentLyricLine } from "./useCurrentLyricLine";

/**
 * Converts the frame-rate ticker into low-frequency current-line renders. It
 * also notifies the follow state at line, lyrics and track boundaries; position
 * advances inside one line never reach the column or resume a held reader.
 */
export function SyncedLyricsColumn(props: {
  readonly lyrics: Parameters<typeof LyricsColumn>[0]["lyrics"];
  readonly focusOpen: boolean;
  readonly autoScroll: boolean;
  readonly geometrySettled: boolean;
  readonly geometrySignature: string;
  readonly duration: number;
  readonly fillMode: LyricFillMode;
  readonly lyricsIdentity: string;
  readonly onCurrentLineBoundary: () => void;
}) {
  const { lyricsIdentity, onCurrentLineBoundary, ...columnProps } = props;
  const currentLineIdx = useCurrentLyricLine(props.lyrics);
  useLayoutEffect(() => {
    onCurrentLineBoundary();
  }, [currentLineIdx, props.lyrics, lyricsIdentity, onCurrentLineBoundary]);
  return <LyricsColumn {...columnProps} currentLineIdx={currentLineIdx} />;
}
