import type { LyricFillMode } from "../settings";
import { LyricsColumn } from "./LyricsColumn";
import { useCurrentLyricLine } from "./useCurrentLyricLine";

/**
 * The lyrics column, synchronized with the playback position.
 *
 * This is the layer between the frame-rate ticker and the column: it holds
 * the *index* of the current line, and the index only changes when the line
 * changes. The column therefore never receives a position, and advancing the
 * position inside the same line re-renders neither the surface nor the lyric
 * rows (design §2.2).
 */
export function SyncedLyricsColumn(props: {
  readonly lyrics: Parameters<typeof LyricsColumn>[0]["lyrics"];
  readonly focusOpen: boolean;
  readonly autoScroll: boolean;
  readonly geometrySettled: boolean;
  readonly geometrySignature: string;
  readonly duration: number;
  readonly fillMode: LyricFillMode;
  readonly onResume: () => void;
  readonly onToggleFocus: () => void;
}) {
  const currentLineIdx = useCurrentLyricLine(props.lyrics);
  return <LyricsColumn {...props} currentLineIdx={currentLineIdx} />;
}
