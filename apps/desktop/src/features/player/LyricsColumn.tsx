import { useLayoutEffect, useRef, useState } from "react";
import type { KeyboardEvent as ReactKeyboardEvent, MouseEvent as ReactMouseEvent } from "react";

import type { LyricFillMode } from "../settings";
import { LyricFillController } from "./LyricFillController";
import { LyricLine } from "./LyricLine";
import type { SongLyrics } from "./useLyrics";
import { isWideLayout } from "./useLyricsStartOffset";
import { IMMERSIVE_OPEN_MS, prefersReducedMotion } from "./useImmersiveTransition";

/**
 * The lyrics area of the immersive surface — the prototype's `.lyrics` block:
 * a scrolling lyrics column, nothing above it.
 *
 * There is deliberately **no** header row. The prototype ships a `.lyrics-label`
 * rule but never renders the element, and the product drops the source label
 * outright: the lyrics own the whole block. 回到当前行 is the one exception —
 * it only exists while auto-follow is paused, so it floats *over* the column
 * (absolutely positioned against the surface, hence immune to the column's own
 * scrolling) instead of pushing the lyrics down a line for the 99% of the time
 * it is not needed.
 *
 * **Synced** (`timed: true`): the current line is highlighted from the
 * authoritative position and clicks seek to that line. Auto-follow pauses on
 * manual scroll and resumes 5 seconds later (or immediately via 回到当前行).
 * **Plain text**: a static list, no current line, no seek.
 * **No lyrics**: an explicit `.lyrics-empty` state, never an empty box.
 *
 * 歌词专注阅读 (`focusOpen`) is a state of this same block, not a second
 * surface and not a button: the prototype makes the whole lyrics card the
 * toggle (`lyricsCard` → `setLyricsFocus` in the prototype),
 * so activating the lyrics area — pointer or keyboard — flips it, and the 收起
 * entry in the immersive surface leaves it again.
 */
export function LyricsColumn(props: {
  lyrics: SongLyrics | null;
  focusOpen: boolean;
  autoScroll: boolean;
  /**
   * The index of the line the playback position points at, or -1.
   *
   * The column never receives the per-frame position: the index comes from a
   * layer that only produces a new value when the index changes, so advancing
   * the position inside the same line re-renders nothing (design §2.2).
   */
  currentLineIdx: number;
  /**
   * False while the immersive surface is opening or closing. `getBoundingClientRect()`
   * then reports the entry/exit `transform`, not final layout — the cover is
   * still scaled down towards the 常驻播放栏, so aligning against it would put
   * the current line near the player bar (issue #168). The alignment waits for
   * the transition to finish instead of writing a scroll position it would have
   * to correct later.
   */
  geometrySettled: boolean;
  geometrySignature: string;
  /** Low-frequency track metadata used only to bound the final lyric line. */
  duration: number;
  fillMode: LyricFillMode;
  onResume: () => void;
  onToggleFocus: () => void;
}) {
  const {
    lyrics,
    focusOpen,
    autoScroll,
    currentLineIdx,
    geometrySettled,
    geometrySignature,
    duration,
    fillMode,
    onResume,
    onToggleFocus,
  } = props;
  const trackRef = useRef<HTMLDivElement>(null);
  const fillControllerRef = useRef<LyricFillController | null>(null);

  useLayoutEffect(() => {
    const track = trackRef.current;
    if (!track || !lyrics?.timed || lyrics.lines.length === 0 || fillMode === "none") return;
    const controller = new LyricFillController({
      track,
      lines: lyrics.lines,
      duration,
      mode: fillMode,
    });
    fillControllerRef.current = controller;
    return () => {
      controller.dispose();
      if (fillControllerRef.current === controller) fillControllerRef.current = null;
    };
  }, [duration, fillMode, lyrics]);

  // A position publish may precede this commit. Refresh separately from the
  // subscription lifecycle so only the committed row is expanded or filled.
  useLayoutEffect(() => {
    fillControllerRef.current?.refresh(currentLineIdx);
  }, [currentLineIdx, duration, fillMode, lyrics]);

  // 歌词专注切换 is a reflow of the same grid; the one-shot settle hides that
  // single-frame change behind a short opacity/4px move. It is added a frame
  // after the layout switch so a rapid toggle restarts it rather than reusing a
  // finished animation, and it is absent under reduced motion (the CSS also
  // guards, in case the preference changes mid-flight).
  const [refocusing, setRefocusing] = useState(false);
  const lastFocusRef = useRef(focusOpen);
  useLayoutEffect(() => {
    if (lastFocusRef.current === focusOpen) return;
    lastFocusRef.current = focusOpen;
    if (prefersReducedMotion()) {
      setRefocusing(false);
      return;
    }
    setRefocusing(false);
    let timer = 0;
    const frame = requestAnimationFrame(() => {
      setRefocusing(true);
      timer = window.setTimeout(() => setRefocusing(false), IMMERSIVE_OPEN_MS);
    });
    return () => {
      cancelAnimationFrame(frame);
      window.clearTimeout(timer);
    };
  }, [focusOpen]);

  // Align the active line with the record's centre, including at either end
  // of the song. Focus and stacked layouts use the lyrics viewport centre.
  //
  // While the surface is opening/closing the cover and shell carry the entry or
  // exit `transform`; measuring them would target the 常驻播放栏 instead of the
  // settled record (issue #168). Skipping the whole effect also means no
  // observer or frame is left behind for geometry that is about to change.
  useLayoutEffect(() => {
    const track = trackRef.current;
    const viewport = track?.closest<HTMLElement>(".lyrics");
    const shell = track?.closest<HTMLElement>(".now-playing-popover");
    if (!geometrySettled || !track || !viewport || !shell || !autoScroll || currentLineIdx < 0)
      return;

    const align = () => {
      const current = track.querySelector<HTMLElement>(`[data-line-idx="${currentLineIdx}"]`);
      if (!current || !viewport.clientHeight) return;
      const bounds = viewport.getBoundingClientRect();
      const cover = (
        shell.querySelector<HTMLElement>(".artwork-stage") ??
        shell.querySelector<HTMLElement>(".playing-cover")
      )?.getBoundingClientRect();
      const targetY =
        !focusOpen && isWideLayout() && cover?.height
          ? cover.top + cover.height / 2
          : bounds.top + viewport.clientHeight / 2;
      const targetOffset = targetY - bounds.top;
      const style = getComputedStyle(viewport);
      const first = track.firstElementChild?.getBoundingClientRect();
      const last = track.lastElementChild?.getBoundingClientRect();
      track.style.setProperty(
        "--lyrics-edge-top",
        `${Math.max(0, targetOffset - parseFloat(style.paddingTop) - (first?.height ?? 0) / 2)}px`,
      );
      track.style.setProperty(
        "--lyrics-edge-bottom",
        `${Math.max(
          0,
          viewport.clientHeight -
            targetOffset -
            parseFloat(style.paddingBottom) -
            (last?.height ?? 0) / 2,
        )}px`,
      );
      const line = current.getBoundingClientRect();
      viewport.scrollTop += line.top + line.height / 2 - targetY;
    };
    // Run after the parent's metadata offset has been applied.
    let frame = requestAnimationFrame(align);
    const schedule = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(align);
    };
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(schedule);
    observer?.observe(viewport);
    observer?.observe(track);
    observer?.observe(shell);
    // `useLyricsStartOffset` writes the column's inline `margin-top` after it
    // measures the metadata block, and `fonts.ready` can resolve well after the
    // entry has settled. That write moves every line without resizing any box
    // the ResizeObserver watches, so watch the viewport's inline style too —
    // otherwise the column keeps a scroll position measured against the
    // pre-offset layout.
    const styleObserver =
      typeof MutationObserver === "undefined" ? null : new MutationObserver(schedule);
    styleObserver?.observe(viewport, { attributes: true, attributeFilter: ["style"] });
    // The settle timer mirrors the CSS duration, but an occluded window can
    // pause the compositor and finish the entry transform later than the timer.
    // Its own `transitionend` is then the only signal left; the re-run is
    // idempotent, so the ordinary path only pays one cheap re-read.
    const onTransitionEnd = (event: TransitionEvent) => {
      const target = event.target as HTMLElement | null;
      if (
        target === shell ||
        target?.classList.contains("artwork-stage") ||
        target?.classList.contains("playing-cover")
      )
        schedule();
    };
    shell.addEventListener("transitionend", onTransitionEnd);
    window.addEventListener("resize", schedule);
    return () => {
      cancelAnimationFrame(frame);
      observer?.disconnect();
      styleObserver?.disconnect();
      shell.removeEventListener("transitionend", onTransitionEnd);
      window.removeEventListener("resize", schedule);
    };
  }, [currentLineIdx, autoScroll, focusOpen, lyrics, geometrySettled, geometrySignature]);

  if (!lyrics || (!lyrics.timed && !lyrics.plainText)) {
    return (
      <div className="lyrics lyrics-empty" data-testid="lyrics-empty">
        <p>暂无歌词</p>
      </div>
    );
  }

  // The prototype's `lyricsCard` is a <button>, so the whole card toggles. Echo
  // cannot copy that: the lyric lines are buttons themselves (they seek), and a
  // button inside a button is invalid. The block therefore toggles on every
  // activation that misses an interactive child, and stays reachable itself.
  const onBlockClick = (event: ReactMouseEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement;
    // `.lyric-line` seeks; 回到当前行 is a separate affordance and must not
    // double as the reading toggle either.
    if (target.closest(".lyric-line, button, a, input, select, textarea")) return;
    onToggleFocus();
  };

  // Keyboard entry (prototype 1793 handles Enter/Space on the same card).
  // Lyric-line buttons own Enter/Space themselves, so only the block's own
  // focus counts.
  const onBlockKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.target !== event.currentTarget) return;
    if (event.key !== "Enter" && event.key !== " ") return;
    event.preventDefault();
    onToggleFocus();
  };

  return (
    <div
      className={`lyrics${focusOpen ? " is-focus" : ""}${refocusing ? " is-refocusing" : ""}`}
      data-testid="lyrics"
      // Named like the prototype's card so the reading toggle is announced
      // without ever being labelled a button it is not.
      aria-label={focusOpen ? "退出歌词专注阅读" : "展开歌词专注阅读"}
      tabIndex={0}
      onClick={onBlockClick}
      onKeyDown={onBlockKeyDown}
    >
      {/* Only while auto-follow is paused (spec: 显示可操作的"回到当前行"入口).
          It floats over the column rather than claiming a row, so the lyrics
          get the whole block back the moment the reader is in sync again. */}
      {!autoScroll ? (
        <button type="button" className="lyrics-resume" onClick={onResume}>
          回到当前行
        </button>
      ) : null}

      {lyrics.timed ? (
        <div
          className="lyrics-track"
          ref={trackRef}
          data-testid="lyrics-list"
          tabIndex={0}
          aria-label="歌词"
        >
          {lyrics.lines.map((line, idx) => (
            <LyricLine
              key={`${line.seconds}-${idx}`}
              line={line}
              index={idx}
              current={idx === currentLineIdx}
              distance={currentLineIdx < 0 ? 4 : Math.min(Math.abs(idx - currentLineIdx), 4)}
            />
          ))}
        </div>
      ) : (
        <div className="lyrics-track" data-testid="lyrics-plain-list">
          {lyrics.plainText.split("\n").map((line, idx) => (
            <span key={idx} className="lyric-line lyrics-line-plain">
              {line}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}

/**
 * Binary-search for the current line index given a sorted (by seconds) line
 * list and the current playback position. Returns the index of the last line
 * whose `seconds <= position`, or -1 if position precedes every line. The LRC
 * parser (task 4.5) pre-sorts timestamps, so the UI only needs a linear search.
 */
