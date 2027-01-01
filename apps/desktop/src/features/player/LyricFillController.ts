import { positionTicker, type PositionTicker } from "../../player/positionTicker";
import type { LyricFillMode } from "../settings";
import { segmentGraphemes } from "./lyricGraphemes";
import { findCurrentLine } from "./useCurrentLyricLine";
import type { LyricsLine } from "./useLyrics";

export type LyricPositionSource = Pick<PositionTicker, "position" | "subscribePosition">;
export type ActiveLyricFillMode = Exclude<LyricFillMode, "none">;

export interface LyricFillControllerOptions {
  readonly track: HTMLElement;
  readonly lines: readonly LyricsLine[];
  readonly duration: number;
  readonly mode: ActiveLyricFillMode;
  readonly ticker?: LyricPositionSource;
}

const clamp01 = (value: number) => Math.max(0, Math.min(1, value));
const percentage = (value: number) => `${(clamp01(value) * 100).toFixed(2)}%`;

/** A finite, positive line interval is required; an uncertain interval stays unfilled. */
export function calculateLyricLineProgress(
  lines: readonly LyricsLine[],
  index: number,
  position: number,
  duration: number,
): number {
  const line = lines[index];
  if (!line || !Number.isFinite(position) || !Number.isFinite(line.seconds)) return 0;
  const end = index + 1 < lines.length ? lines[index + 1].seconds : duration;
  if (!Number.isFinite(end) || end <= line.seconds) return 0;
  return clamp01((position - line.seconds) / (end - line.seconds));
}

/**
 * Owns imperative fill DOM for one timed lyrics track. React commits the current
 * index and calls refresh; frame updates only write CSS on that committed row.
 */
export class LyricFillController {
  private readonly track: HTMLElement;
  private readonly lines: readonly LyricsLine[];
  private readonly duration: number;
  private readonly mode: ActiveLyricFillMode;
  private readonly ticker: LyricPositionSource;
  private readonly unsubscribe: () => void;
  private currentLineIdx = -1;
  private activeRow: HTMLElement | null = null;
  private activeIndex = -1;
  private activeText = "";
  private activeVisual: HTMLElement | null = null;
  private characters: HTMLElement[] = [];
  private lastRowFill: string | null = null;
  private lastCharacterFills: string[] = [];
  private disposed = false;

  constructor(options: LyricFillControllerOptions) {
    this.track = options.track;
    this.lines = options.lines;
    this.duration = options.duration;
    this.mode = options.mode;
    this.ticker = options.ticker ?? positionTicker;
    this.unsubscribe = this.ticker.subscribePosition(this.onPosition);
  }

  refresh(currentLineIdx: number): void {
    if (this.disposed) return;
    this.currentLineIdx = currentLineIdx;
    this.updateAt(this.ticker.position());
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.unsubscribe();
    this.clearActiveRow();
    this.currentLineIdx = -1;
  }

  private readonly onPosition = (position: number | null): void => {
    if (!this.disposed) this.updateAt(position);
  };

  private updateAt(position: number | null): void {
    if (position === null || this.currentLineIdx < 0) {
      this.clearActiveRow();
      return;
    }
    // A ticker publish can precede the React commit for a new line. Remove the
    // old fill now; refresh will initialize the new row after that commit.
    if (findCurrentLine(this.lines, position) !== this.currentLineIdx) {
      this.clearActiveRow();
      return;
    }
    this.activateRow(this.currentLineIdx);
    const progress = calculateLyricLineProgress(
      this.lines,
      this.currentLineIdx,
      position,
      this.duration,
    );
    if (this.mode === "line") this.writeRowFill(percentage(progress));
    else this.writeCharacterFills(progress);
  }

  private activateRow(index: number): void {
    const line = this.lines[index];
    const row = line ? this.track.querySelector<HTMLElement>(`[data-line-idx="${index}"]`) : null;
    if (!line || !row) {
      this.clearActiveRow();
      return;
    }
    if (this.activeRow === row && this.activeIndex === index && this.activeText === line.text)
      return;

    this.clearActiveRow();
    this.activeRow = row;
    this.activeIndex = index;
    this.activeText = line.text;
    this.activeVisual = row.querySelector<HTMLElement>(".lyric-text");
    if (this.mode !== "estimatedCharacters") return;

    const visual = this.activeVisual;
    if (!visual) return;
    const fragment = document.createDocumentFragment();
    this.characters = segmentGraphemes(line.text).map((grapheme) => {
      const character = document.createElement("span");
      character.className = "lyric-char";
      character.setAttribute("aria-hidden", "true");
      character.textContent = grapheme;
      fragment.appendChild(character);
      return character;
    });
    visual.replaceChildren(fragment);
  }

  private writeRowFill(fill: string): void {
    if (!this.activeRow || this.lastRowFill === fill) return;
    this.activeRow.style.setProperty("--lyric-fill", fill);
    this.lastRowFill = fill;
  }

  private writeCharacterFills(progress: number): void {
    const count = this.characters.length;
    for (let index = 0; index < count; index += 1) {
      const fill = percentage(progress * count - index);
      if (this.lastCharacterFills[index] === fill) continue;
      this.characters[index].style.setProperty("--lyric-fill", fill);
      this.lastCharacterFills[index] = fill;
    }
  }

  private clearActiveRow(): void {
    if (this.activeVisual && this.mode === "estimatedCharacters") {
      this.activeVisual.replaceChildren(document.createTextNode(this.activeText));
    }
    this.activeRow?.style.removeProperty("--lyric-fill");
    this.activeRow = null;
    this.activeIndex = -1;
    this.activeText = "";
    this.activeVisual = null;
    this.characters = [];
    this.lastRowFill = null;
    this.lastCharacterFills = [];
  }
}
