/**
 * The macOS notch player window's only view (openspec `macos-notch-player`).
 *
 * It is a **third view of one playback session**, never a second player: every
 * value comes from the authoritative `PlayerSnapshot` and every control calls
 * the same commands the player bar uses (`player_control` / `seek` /
 * `set_favorite`). Visual structure and class names come from
 * `docs/prototype/echo-macos-notch-player.html` via the generated `notch.css`,
 * so the shipped surface cannot drift from the reviewed prototype.
 *
 * Window sizing is part of the interaction: the companion window is only as big
 * as the collapsed bar, and it grows *before* the panel animates (and shrinks
 * *after* it collapses) so the CSS transition is never clipped by the window
 * frame. The renderer therefore awaits `notch_player_set_expanded` instead of
 * animating first.
 *
 * Keyboard: a non-activating window cannot become key, so this surface is
 * pointer-only by design. It must never be the only way to reach a control —
 * the player bar, the menu-bar status row and the system media keys remain the
 * keyboard/AT paths (see the spec's "不得成为唯一入口" requirement).
 */

import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react";

import { assetUrl, bridge, subscribeScoped } from "../../bridge";
import { NOTCH_HOVER_EVENT } from "../../ipc/ipc-types.generated";
import { useCoverKeys } from "../../app/coverArt";
import { Icon } from "../../app/Icon";
import { usePlayerPosition, usePlayerSnapshot } from "../../player/playerStore";
import { positionTicker } from "../../player/positionTicker";
import { formatDuration, setSongFavorite } from "../library";
import { modeFor, useSongDetail } from "../player";

/** React 18's intrinsic-element typings predate the `inert` attribute. Spread it
 * as a plain attribute so the browser's native inert semantics apply: the
 * collapsed panel must not be reachable, and the ears must not be while the
 * panel is open. */
function inertProps(inert: boolean): Record<string, string> {
  return inert ? { inert: "" } : {};
}

/** Collapse starts after this idle beat, so a pointer brushing past the bar
 * does not flap the panel open and shut. */
const COLLAPSE_DELAY_MS = 90;
/** The collapse transition in `notch.css` is 380 ms; shrink the window only
 * after it finishes, otherwise the panel would be clipped mid-animation. */
const COLLAPSE_ANIMATION_MS = 420;

export function NotchPlayer({ openOnMount = false }: { openOnMount?: boolean }) {
  const snapshot = usePlayerSnapshot();
  // The anchor arrives at the publish rate (10 Hz). The fill itself is driven
  // at frame rate by the shared ticker, which writes the custom property
  // straight onto the element — no per-frame React render.
  const anchor = usePlayerPosition() ?? 0;
  const [dragPosition, setDragPosition] = useState<number | null>(null);
  const position = dragPosition ?? anchor;
  const songId = snapshot.currentSongId;
  const detail = useSongDetail(songId);
  const coverKeys = useCoverKeys(songId ? [songId] : []);

  const hasCurrent = snapshot.currentQueueEntryId !== null;
  const isTemporary = hasCurrent && snapshot.currentCanImport;
  const isPlaying = snapshot.state === "playing" && hasCurrent;

  const coverKey = songId ? (coverKeys.get(songId) ?? null) : (snapshot.currentCoverKey ?? null);
  const [failedCover, setFailedCover] = useState<string | null>(null);
  const artwork = coverKey && failedCover !== coverKey ? assetUrl(coverKey, "list") : null;

  const duration = snapshot.duration ?? detail?.durationS ?? 0;
  const title = isTemporary ? snapshot.currentTitle : (detail?.title ?? snapshot.currentTitle);
  const artist =
    detail?.artist ?? snapshot.currentArtist ?? (duration > 0 ? formatDuration(duration) : null);

  const mode = modeFor(snapshot.mode);

  // The housing width drives both the drawn bezel and (in Rust) the collapsed
  // window width, so the cover and the bars always sit clear of the bezel on
  // every MacBook size. It is a runtime value, never a stylesheet constant.
  const [notchWidth, setNotchWidth] = useState<number | null>(null);
  useEffect(() => {
    let current = true;
    void bridge
      .call("get_notch_player_state")
      .then((state) => {
        if (current) setNotchWidth(state.notchWidth);
      })
      .catch(() => {
        // Without the value the stylesheet's fallback keeps the prototype's
        // proportions; the window itself is still sized by Rust.
      });
    return () => {
      current = false;
    };
  }, []);

  // --- window growth protocol -------------------------------------------------
  const [expanded, setExpanded] = useState(false);
  const expandedRef = useRef(false);
  const draggingRef = useRef(false);
  const insideRef = useRef(false);
  // The progress fill is driven at frame rate by the shared ticker, which
  // writes the custom property straight onto the element.
  const fillRef = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    const fill = fillRef.current;
    if (!fill) return;
    return positionTicker.subscribeElement(fill, () => duration);
  }, [duration]);
  // A drag owns the thumb until the authoritative position confirms the seek.
  useEffect(() => {
    if (dragPosition === null) return;
    if (Math.abs(anchor - dragPosition) <= 0.5) {
      setDragPosition(null);
      return;
    }
    const timer = window.setTimeout(() => setDragPosition(null), 1200);
    return () => window.clearTimeout(timer);
  }, [anchor, dragPosition]);
  const collapseTimer = useRef<number | null>(null);
  const shrinkTimer = useRef<number | null>(null);

  const clearTimers = useCallback(() => {
    if (collapseTimer.current !== null) {
      window.clearTimeout(collapseTimer.current);
      collapseTimer.current = null;
    }
    if (shrinkTimer.current !== null) {
      window.clearTimeout(shrinkTimer.current);
      shrinkTimer.current = null;
    }
  }, []);

  const expand = useCallback(async () => {
    insideRef.current = true;
    clearTimers();
    if (expandedRef.current) return;
    // Claim the state before the round trip so a second enter cannot queue a
    // duplicate resize while the first one is in flight.
    expandedRef.current = true;
    try {
      await bridge.call("notch_player_set_expanded", { expanded: true });
      if (expandedRef.current) setExpanded(true);
    } catch {
      // The window refused (closed, or the preference turned off): stay
      // collapsed rather than showing a panel the window cannot host.
      expandedRef.current = false;
    }
  }, [clearTimers]);

  const collapse = useCallback(() => {
    insideRef.current = false;
    if (draggingRef.current || !expandedRef.current) return;
    if (collapseTimer.current !== null) window.clearTimeout(collapseTimer.current);
    collapseTimer.current = window.setTimeout(() => {
      collapseTimer.current = null;
      expandedRef.current = false;
      setExpanded(false);
      shrinkTimer.current = window.setTimeout(() => {
        shrinkTimer.current = null;
        void bridge.fireAndForget("notch_player_set_expanded", { expanded: false });
      }, COLLAPSE_ANIMATION_MS);
    }, COLLAPSE_DELAY_MS);
  }, []);

  useEffect(() => clearTimers, [clearTimers]);

  // Hover arrives from the shell, not (only) from the DOM: `WKWebView`'s own
  // tracking areas are active only while Echo is the front app, so a hover from
  // another app used to do nothing until the user clicked first. The window's
  // `.activeAlways` tracking area reports "inside / outside" regardless of
  // activation; the DOM handlers stay as the browser/dev fallback.
  useEffect(
    () =>
      subscribeScoped<boolean>(
        NOTCH_HOVER_EVENT,
        (inside) => {
          if (inside) void expand();
          else collapse();
        },
        () => {
          if (openOnMount)
            void bridge.fireAndForget("notch_player_set_expanded", { expanded: false });
        },
        // The first enter happened in the native strip before this page
        // existed. Only hand over once we can receive an immediate exit.
        () => {
          if (openOnMount) void expand();
        },
      ),
    [expand, collapse, openOnMount],
  );

  // A pointer released outside the window must not leave the panel pinned.
  useEffect(() => {
    const release = () => {
      if (!draggingRef.current) return;
      draggingRef.current = false;
      if (!insideRef.current) collapse();
    };
    window.addEventListener("pointerup", release);
    window.addEventListener("pointercancel", release);
    return () => {
      window.removeEventListener("pointerup", release);
      window.removeEventListener("pointercancel", release);
    };
  }, [collapse]);

  function command(action: string) {
    void bridge.fireAndForget("player_control", { action });
  }

  const favorite = detail?.favorite ?? false;
  const favoriteDisabled = !songId || detail === null;

  return (
    <div
      className="notch-player"
      data-expanded={expanded}
      data-playing={isPlaying}
      data-empty={!hasCurrent}
      data-temporary={isTemporary}
      role="group"
      aria-label="Echo 刘海播放器"
      // The whole bar is the hover target, including the housing strip in the
      // middle: the window already covers that area at `NSStatusWindowLevel`,
      // so claiming its hover costs the app underneath nothing visible and
      // gives the user the largest, most forgiving target on the bar.
      onPointerEnter={() => void expand()}
      style={
        notchWidth === null
          ? undefined
          : ({ "--notch-hw-width": `${notchWidth}px` } as CSSProperties)
      }
      onPointerLeave={collapse}
      data-testid="notch-player"
    >
      <div className="notch-surface">
        <div className="ears" aria-hidden="true" {...inertProps(expanded)}>
          {/* Decorative collapsed-state content: the hover target is the bar
              itself, so neither ear needs a handler of its own. */}
          <div className="ear ear-left" data-testid="notch-ear-left">
            <span className={`thumb${artwork ? " has-image" : ""}`}>
              {artwork ? (
                <img
                  loading="lazy"
                  decoding="async"
                  src={artwork}
                  alt=""
                  onError={() => setFailedCover(coverKey)}
                />
              ) : null}
            </span>
          </div>
          <div className="ear ear-right" data-testid="notch-ear-right">
            <span className="playing-bars compact">
              <i />
              <i />
              <i />
            </span>
          </div>
        </div>

        <div className="panel" {...inertProps(!expanded)}>
          <div className="panel-head">
            <span className={`panel-cover${artwork ? " has-image" : ""}`}>
              {artwork ? (
                <img
                  loading="lazy"
                  decoding="async"
                  src={artwork}
                  alt=""
                  onError={() => setFailedCover(coverKey)}
                />
              ) : null}
            </span>
            <div className="panel-meta">
              <b className={`panel-title${title ? "" : " is-empty"}`}>{title ?? "—"}</b>
              <span className="panel-sub">{artist ?? "未在播放"}</span>
            </div>
            <span className="panel-tag">临时</span>
            <div className="panel-actions">
              <div className="panel-bars">
                <span className="playing-bars">
                  <i />
                  <i />
                  <i />
                </span>
              </div>
              <button
                className="notch-collapse"
                type="button"
                aria-label="收起刘海播放器"
                onClick={collapse}
              >
                <Icon name="chevronUp" />
              </button>
            </div>
          </div>

          <div className="panel-progress">
            <div className="progress-line">
              <span className="progress-fill" aria-hidden="true" ref={fillRef} />
              <input
                className="progress"
                type="range"
                role="slider"
                aria-label="播放进度"
                aria-valuetext={`${formatDuration(position)} / ${formatDuration(duration)}`}
                min={0}
                max={duration || 0}
                step="any"
                value={Math.min(position, duration || 0)}
                disabled={!hasCurrent || duration <= 0}
                onPointerDown={() => {
                  draggingRef.current = true;
                }}
                onChange={(event) => {
                  const next = Number(event.target.value);
                  // The drag owns the thumb until the authoritative position
                  // confirms the seek; the anchor arrives up to 100 ms later
                  // and would otherwise snap the thumb back.
                  setDragPosition(next);
                  void bridge.fireAndForget("seek", { position: next });
                }}
              />
            </div>
            <div className="progress-times">
              <span>{formatDuration(position)}</span>
              <span>{formatDuration(duration)}</span>
            </div>
          </div>

          <div className="panel-controls">
            <button
              className={`notch-control${favorite ? " is-favorite" : ""}`}
              type="button"
              aria-label={favorite ? "取消喜欢当前歌曲" : "喜欢当前歌曲"}
              aria-pressed={favorite}
              disabled={favoriteDisabled}
              onClick={() => {
                if (!songId || detail === null) return;
                void setSongFavorite({ id: songId, favorite }, !favorite);
              }}
              data-testid="notch-favorite"
            >
              <Icon name="heart" filled={favorite} />
            </button>
            <button
              className="notch-control"
              type="button"
              aria-label="上一首"
              disabled={!hasCurrent}
              onClick={() => command("previous")}
            >
              <Icon name="previous" />
            </button>
            <button
              className="notch-control control-play"
              type="button"
              aria-label={isPlaying ? "暂停" : "播放"}
              disabled={!hasCurrent}
              onClick={() => command(isPlaying ? "pause" : "play")}
              data-testid="notch-play"
            >
              <Icon name={isPlaying ? "pause" : "play"} />
            </button>
            <button
              className="notch-control"
              type="button"
              aria-label="下一首"
              disabled={!hasCurrent}
              onClick={() => command("next")}
            >
              <Icon name="next" />
            </button>
            <button
              className="notch-control"
              type="button"
              id="btn-mode"
              aria-label={mode.label}
              title={mode.label}
              aria-pressed={snapshot.mode !== "sequential"}
              data-mode={snapshot.mode}
              disabled={!hasCurrent}
              onClick={() => command(`mode:${mode.next}`)}
              data-testid="notch-mode"
            >
              <Icon name={mode.icon} />
            </button>
          </div>
        </div>
      </div>
      <div className="hardware-notch" aria-hidden="true" data-testid="notch-housing" />
    </div>
  );
}
