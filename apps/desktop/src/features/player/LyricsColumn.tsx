import { useLayoutEffect, useRef, useState } from "react";

import type { LyricFillMode } from "../settings";
import { LyricFillController } from "./LyricFillController";
import { LyricLine } from "./LyricLine";
import type { SongLyrics } from "./useLyrics";
import { isWideLayout } from "./useLyricsStartOffset";
import { IMMERSIVE_OPEN_MS, prefersReducedMotion } from "./useImmersiveTransition";

function cssTimeMs(value: string | undefined): number {
  return (value ?? "").split(",").reduce((latest, part) => {
    const trimmed = part.trim();
    const numeric = Number.parseFloat(trimmed);
    if (!Number.isFinite(numeric)) return latest;
    return Math.max(latest, trimmed.endsWith("ms") ? numeric : numeric * 1000);
  }, 0);
}

/**
 * The lyrics area of the immersive surface — the prototype's `.lyrics` block:
 * a scrolling lyrics column, nothing above it.
 *
 * There is deliberately no header row or resume action. Synced rows highlight
 * the authoritative current line and seek when activated. Following resumes at
 * a current-line, lyrics or track boundary after a reader hold; identical-line
 * renders do not scroll. Plain text is static and no lyrics has an empty state.
 *
 * Focus changes only rearrange this block. The region remains keyboard
 * scrollable, but blank clicks and Enter/Space have no focus-mode behavior.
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

    let frame = 0;
    let settleTimer = 0;
    let pendingKey = "";
    let lastAlignedKey = "";
    const coverElement = () =>
      shell.querySelector<HTMLElement>(".artwork-stage") ??
      shell.querySelector<HTMLElement>(".playing-cover");
    const geometryKey = () => {
      const current = track.querySelector<HTMLElement>(`[data-line-idx="${currentLineIdx}"]`);
      const cover = coverElement()?.getBoundingClientRect();
      const shellBounds = shell.getBoundingClientRect();
      const edgeTop = Number.parseFloat(track.style.getPropertyValue("--lyrics-edge-top")) || 0;
      const edgeBottom =
        Number.parseFloat(track.style.getPropertyValue("--lyrics-edge-bottom")) || 0;
      const contentHeight =
        track.scrollHeight > 0 ? track.scrollHeight - edgeTop - edgeBottom : track.scrollHeight;
      return [
        viewport.clientWidth,
        viewport.clientHeight,
        viewport.style.marginTop,
        shellBounds.width,
        shellBounds.height,
        cover?.top ?? "",
        cover?.height ?? "",
        current?.getBoundingClientRect().height ?? "",
        track.firstElementChild?.getBoundingClientRect().height ?? "",
        track.lastElementChild?.getBoundingClientRect().height ?? "",
        contentHeight,
      ].join("|");
    };
    const align = () => {
      pendingKey = "";
      const current = track.querySelector<HTMLElement>(`[data-line-idx="${currentLineIdx}"]`);
      if (!current || !viewport.clientHeight) return;
      const bounds = viewport.getBoundingClientRect();
      const cover = coverElement()?.getBoundingClientRect();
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
      lastAlignedKey = geometryKey();
    };
    const schedule = () => {
      const key = geometryKey();
      if (key === pendingKey || key === lastAlignedKey) return;
      pendingKey = key;
      cancelAnimationFrame(frame);
      window.clearTimeout(settleTimer);
      const line = track.querySelector<HTMLElement>(".lyric-line");
      const lineStyle = line ? getComputedStyle(line) : null;
      const settleMs = prefersReducedMotion()
        ? 0
        : cssTimeMs(lineStyle?.transitionDuration) + cssTimeMs(lineStyle?.transitionDelay);
      if (settleMs > 0) {
        settleTimer = window.setTimeout(() => {
          frame = requestAnimationFrame(align);
        }, settleMs);
      } else {
        frame = requestAnimationFrame(align);
      }
    };
    // Run after the parent's metadata offset and current-row typography settle.
    schedule();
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
      window.clearTimeout(settleTimer);
      observer?.disconnect();
      styleObserver?.disconnect();
      shell.removeEventListener("transitionend", onTransitionEnd);
      window.removeEventListener("resize", schedule);
    };
  }, [currentLineIdx, autoScroll, focusOpen, lyrics, geometrySettled, geometrySignature]);

  if (!lyrics || (!lyrics.timed && !lyrics.plainText)) {
    return (
      <div
        className="lyrics lyrics-empty"
        data-testid="lyrics-empty"
        tabIndex={0}
        aria-label="歌词；点击歌词行可定位播放"
      >
        <p>暂无歌词</p>
      </div>
    );
  }

  return (
    <div
      className={`lyrics${focusOpen ? " is-focus" : ""}${refocusing ? " is-refocusing" : ""}`}
      data-testid="lyrics"
      aria-label="歌词；点击歌词行可定位播放"
      tabIndex={0}
    >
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
