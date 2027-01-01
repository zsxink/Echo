/**
 * The prototype's immersive surface: theme artwork, song metadata and lyrics
 * over the still-live 常驻播放栏. Playback comes from the authoritative snapshot;
 * opening, closing and lyrics focus never issue a transport command.
 *
 * Lyrics focus is a layout of this surface, toggled only by the dedicated
 * titlebar button. It is not an overlay tier: while focused, the immersive
 * registration stays on the stack but declines Escape, leaving higher layers
 * unaffected. The collapse button always closes the whole player.
 *
 * Manual reader input holds lyric following until a current-line or track
 * boundary. Data fetching, following, stable-geometry measurement, transitions
 * and artwork each live in their own module (CODE_STANDARDS §6).
 */

import {
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type MutableRefObject,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";

import { OverlayTier, useFocusTrap, useOverlay } from "../../app/overlays";
import { Icon } from "../../app/Icon";
import { usePlayerSnapshot, usePlayerUi, playerStore } from "../../player/playerStore";
import { formatDuration } from "../library";
import { useSongDetail } from "./useSongDetail";
import { useOptionalCollectionNavigation } from "../library";
import { clearArtworkTint } from "./useArtworkTint";
import { useLyrics } from "./useLyrics";
import { useLyricsFollow } from "./useLyricsFollow";
import { useLyricsStartOffset } from "./useLyricsStartOffset";
import { SyncedLyricsColumn } from "./SyncedLyricsColumn";
import { useImmersiveTransition, type ImmersivePhase } from "./useImmersiveTransition";
import { useImmersiveCoverFlip } from "./useImmersiveCoverFlip";
import { ImmersiveArtwork } from "./ImmersiveArtwork";
import { immersiveGeometrySignature } from "./immersiveGeometry";
import { useAppearance } from "../settings";

// Component

export function ImmersivePlayer() {
  const snapshot = usePlayerSnapshot();
  const ui = usePlayerUi();
  const { immersiveBackgroundStyle, theme } = useAppearance();
  const geometrySignature = immersiveGeometrySignature(theme);

  // Issue #85: the surface outlives `ui.immersiveOpen` by one short exit so the
  // close is continuous. `phase` is the only mount authority; the overlay stack
  // and focus trap keep reading the authoritative flag, so Escape/pointer/focus
  // semantics end the moment the user closes, not when the animation ends.
  const { phase, settled } = useImmersiveTransition(ui.immersiveOpen);

  // 歌词专注阅读 is cleared together with `immersiveOpen`, but the exiting
  // surface must not reflow into the ordinary layout first: remember whether the
  // *last stable* frame was focused and keep that layout until unmount.
  const closingFocusRef = useRef(false);
  if (phase === "closed") closingFocusRef.current = false;
  // While a close is already requested `ui.focusOpen` has been cleared in the
  // same store update, but `phase` has not caught up yet. Remember the last
  // frame in which the surface was still authoritative instead of adopting that
  // interim false.
  else if (phase !== "closing" && ui.immersiveOpen) closingFocusRef.current = ui.focusOpen;
  const focusLayout =
    phase === "closed" ? false : phase === "closing" ? closingFocusRef.current : ui.focusOpen;

  useLayoutEffect(() => {
    const body = document.body;
    body.classList.toggle("player-mode-open", phase !== "closed");
    body.classList.toggle("player-mode-entering", phase === "opening");
    body.classList.toggle("player-mode-closing", phase === "closing");
    body.classList.toggle("lyrics-focus-open", focusLayout);
    body.classList.toggle(
      "player-mode-light",
      phase !== "closed" && immersiveBackgroundStyle === "light",
    );
    body.classList.toggle(
      "player-mode-dark",
      phase !== "closed" && immersiveBackgroundStyle === "dark",
    );
    return () => {
      body.classList.remove(
        "player-mode-open",
        "player-mode-entering",
        "player-mode-closing",
        "player-mode-light",
        "player-mode-dark",
        "lyrics-focus-open",
      );
    };
  }, [phase, focusLayout, immersiveBackgroundStyle]);

  // Keep the cover's colour through the exit: clearing it at close time would
  // snap the surface and the 常驻播放栏 back to the theme on the first frame of
  // the fade. Cleanup happens only when the surface is actually gone.
  useLayoutEffect(() => {
    if (phase === "closed") clearArtworkTint();
  }, [phase]);
  useLayoutEffect(() => () => clearArtworkTint(), []);

  // Lyrics focus remains inside this one registration. Escape is ignored while
  // focused, without deleting the registration or reaching a lower layer.
  const shellRef = useRef<HTMLDivElement>(null);
  useImmersiveCoverFlip(shellRef, phase, geometrySignature);
  useOverlay({
    tier: OverlayTier.Immersive,
    onClose: () => playerStore.setImmersiveOpen(false),
    containerRef: shellRef,
    enabled: ui.immersiveOpen,
    escapeEnabled: !ui.focusOpen,
  });
  // Both titlebar actions portal to body so they can sit above the drag strip;
  // the trap treats their shared slot as part of this same overlay.
  const dismissSlotRef = useRef<HTMLDivElement | null>(null);
  useFocusTrap(shellRef, ui.immersiveOpen, dismissSlotRef);

  if (phase === "closed") {
    return null;
  }

  return (
    <ImmersiveBody
      snapshot={snapshot}
      shellRef={shellRef}
      dismissSlotRef={dismissSlotRef}
      phase={phase}
      geometrySettled={settled}
      geometrySignature={geometrySignature}
      focusLayout={focusLayout}
      onClose={() => playerStore.setImmersiveOpen(false)}
    />
  );
}

// Body

const READER_SCROLL_KEYS = new Set([
  "ArrowDown",
  "ArrowUp",
  "PageDown",
  "PageUp",
  "Home",
  "End",
  " ",
]);

function ImmersiveBody(props: {
  snapshot: ReturnType<typeof usePlayerSnapshot>;
  shellRef: RefObject<HTMLDivElement>;
  dismissSlotRef: MutableRefObject<HTMLDivElement | null>;
  phase: ImmersivePhase;
  /** True once the entry transform has finished (issue #168). */
  geometrySettled: boolean;
  geometrySignature: string;
  focusLayout: boolean;
  onClose: () => void;
}) {
  const {
    snapshot,
    onClose,
    shellRef,
    dismissSlotRef,
    phase,
    geometrySettled,
    geometrySignature,
    focusLayout,
  } = props;
  const ui = usePlayerUi();
  const { theme } = useAppearance();
  const hasCurrent = snapshot.currentQueueEntryId !== null;

  // The surface is a z-index: 8 stacking context below the titlebar drag strip
  // (40) and window controls (45). Portaling the actions keeps both reachable
  // in the titlebar chrome while their slot remains in the surface focus trap.
  const [dismissSlot] = useState(() => document.createElement("div"));
  useLayoutEffect(() => {
    document.body.appendChild(dismissSlot);
    dismissSlotRef.current = dismissSlot;
    return () => {
      dismissSlot.remove();
      if (dismissSlotRef.current === dismissSlot) dismissSlotRef.current = null;
    };
  }, [dismissSlot, dismissSlotRef]);

  // Once the exit starts the surface is visually present but no longer an
  // interactive layer: the overlay stack already dropped it, and this makes the
  // same fact true for pointer, Tab and assistive technology. `inert` is
  // written as an attribute (React 18 does not type it); `aria-hidden` and the
  // stylesheet's `pointer-events: none` are the cross-WebView fallbacks.
  useLayoutEffect(() => {
    for (const region of [shellRef.current, dismissSlotRef.current]) {
      if (!region) continue;
      if (phase === "closing") {
        region.setAttribute("aria-hidden", "true");
        region.setAttribute("inert", "");
      } else {
        region.removeAttribute("aria-hidden");
        region.removeAttribute("inert");
      }
    }
  }, [phase, shellRef, dismissSlotRef]);

  // Metadata for the current library song. The body no longer remounts per
  // queue entry (issue #85): `useSongDetail` / `useLyrics` reset on `songId`, so
  // the surface keeps its node, scroll container, focus state and entry
  // animation across a track change.
  const detail = useSongDetail(snapshot.currentSongId);
  // Issue #118: the overlay covers the workspace, so its links ask the shell
  // through the same optional context the list rows use.
  const navigation = useOptionalCollectionNavigation();
  const libraryLyrics = useLyrics(snapshot.currentSongId);
  const lyrics = snapshot.currentSongId ? libraryLyrics : (snapshot.currentLyrics ?? null);

  const { autoScroll, holdReaderPosition, resumeAtBoundary } = useLyricsFollow();

  // Capture input on the surface because wide layouts scroll `.lyrics`, while
  // the 761–980px layout can also scroll the surface itself. Programmatic
  // alignment emits only scroll events, so it cannot hold the reader's position.
  const onReaderKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement;
    if (target.closest('input, textarea, select, [contenteditable="true"]')) return;
    if (event.key === " " && target.closest('button, a, [role="button"]')) return;
    if (READER_SCROLL_KEYS.has(event.key)) holdReaderPosition();
  };

  const title =
    detail?.title ?? snapshot.currentTitle ?? (snapshot.currentSongId ? "当前歌曲" : "未命名");
  const artist = detail?.artist ?? snapshot.currentArtist ?? null;
  const album = detail?.album ?? snapshot.currentAlbum ?? null;
  const duration = snapshot.duration ?? detail?.durationS ?? 0;

  // Everything that changes the *rendered height* of the metadata block: the
  // lyrics column is offset below it by measurement, not by the stylesheet.
  // 歌词专注阅读 is part of the same geometry question — that layout gives the
  // lyrics the whole surface and owns their margin itself, so the measurement
  // has to be told to stand down and re-run on the way back.
  const infoSignature = `${title}|${artist ?? ""}|${album ?? ""}|${duration}`;
  useLyricsStartOffset(shellRef, infoSignature, focusLayout, geometrySignature);

  const toggleFocus = () => {
    const entering = !ui.focusOpen;
    playerStore.setFocusOpen(entering);
    if (entering) shellRef.current?.querySelector<HTMLElement>(".lyrics")?.focus();
  };

  return (
    <div
      className="now-playing-popover"
      data-testid="immersive"
      data-phase={phase}
      data-playing={snapshot.state === "playing"}
      data-focus={focusLayout}
      role="dialog"
      aria-labelledby="now-title"
      ref={shellRef}
      onWheelCapture={holdReaderPosition}
      onTouchMoveCapture={holdReaderPosition}
      onKeyDownCapture={onReaderKeyDown}
    >
      {createPortal(
        <div className="immersive-top-actions">
          <button
            type="button"
            id="btn-toggle-lyrics-focus"
            className="imm-top-btn"
            aria-label={ui.focusOpen ? "退出歌词专注模式" : "进入歌词专注模式"}
            aria-pressed={ui.focusOpen}
            onClick={toggleFocus}
          >
            <Icon name="textLines" />
          </button>
          <button
            type="button"
            id="btn-collapse-immersive"
            className="imm-top-btn mode-dismiss"
            aria-label="收起播放器"
            onClick={onClose}
            data-testid="close-player-mode"
          >
            <Icon name="chevronDown" />
          </button>
        </div>,
        dismissSlot,
      )}

      {!hasCurrent ? (
        <p className="now-playing-empty">未在播放</p>
      ) : (
        <>
          <ImmersiveArtwork
            songId={snapshot.currentSongId}
            currentCoverKey={snapshot.currentCoverKey}
            state={snapshot.state}
          />

          <div className="now-playing-info" data-testid="now-playing-info">
            <h3 className="now-title" id="now-title" data-testid="immersive-song">
              {title}
            </h3>
            <p className="song-meta">
              {/* 原型用全角空格 U+3000 分隔「歌手 / 专辑 / 时长」，
                    这里写成转义，避免 no-irregular-whitespace，字符保持一致。 */}
              {`歌手：`}
              {navigation && detail?.artistKey ? (
                <button
                  type="button"
                  className="song-meta-link"
                  aria-label={`打开歌手 ${artist ?? ""}`}
                  onClick={() => {
                    const key = detail.artistKey;
                    if (!key) return;
                    playerStore.setFocusOpen(false);
                    playerStore.setImmersiveOpen(false);
                    navigation.openArtist(key);
                  }}
                >
                  {artist ?? "未知艺人"}
                </button>
              ) : (
                (artist ?? "未知艺人")
              )}
              {album && detail?.albumKey && navigation ? (
                <>
                  {"\u3000专辑："}
                  <button
                    type="button"
                    className="song-meta-link"
                    aria-label={`打开专辑 ${album}`}
                    onClick={() => {
                      const key = detail.albumKey;
                      if (!key) return;
                      playerStore.setFocusOpen(false);
                      playerStore.setImmersiveOpen(false);
                      navigation.openAlbum(key);
                    }}
                  >
                    {album}
                  </button>
                </>
              ) : album ? (
                `\u3000专辑：${album}`
              ) : (
                ""
              )}
              {duration > 0 ? `\u3000${formatDuration(duration)}` : ""}
            </p>
          </div>

          <SyncedLyricsColumn
            lyrics={lyrics}
            focusOpen={focusLayout}
            autoScroll={autoScroll}
            geometrySettled={geometrySettled}
            geometrySignature={geometrySignature}
            duration={duration}
            fillMode={theme.lyrics.fill}
            lyricsIdentity={`${snapshot.currentQueueEntryId ?? ""}:${snapshot.currentSongId ?? ""}`}
            onCurrentLineBoundary={resumeAtBoundary}
          />
        </>
      )}

      {/* No transport strip inside the surface: the prototype keeps every
            playback control in the 常驻播放栏, which stays live (and turns to
            glass) beneath the immersive surface. Repeating 上一首/播放/下一首/模式
            up here duplicated the bar and ate the lyrics column. */}
    </div>
  );
}
