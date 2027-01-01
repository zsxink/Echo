/** Declarative vinyl/square artwork and the shared immersive cover lifecycle. */

import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";

import { useCoverKeys } from "../../app/coverArt";
import { Icon } from "../../app/Icon";
import { assetUrl } from "../../bridge";
import type { UiPlayerSnapshot } from "../../player/playerStore";
import { useAppearance } from "../settings";
import type { ArtworkPlaybackState, ArtworkSize, ImmersiveArtworkDefinition } from "../settings";
import { useArtworkTint } from "./useArtworkTint";
import { IMMERSIVE_EXIT_MS, prefersReducedMotion } from "./useImmersiveTransition";

const ARTWORK_SIZE_PX: Readonly<Record<ArtworkSize, number>> = {
  small: 320,
  medium: 410,
  large: 480,
};

type SnapshotPlaybackState = UiPlayerSnapshot["state"] | "idle";

function playbackState(state: SnapshotPlaybackState): ArtworkPlaybackState {
  if (state === "playing" || state === "paused" || state === "stopped" || state === "idle") {
    return state;
  }
  return state === "loading" ? "idle" : "stopped";
}

function ArtworkLayers({
  artwork,
  previousArtwork,
  failedCoverId,
  coverIdentity,
  shape,
  onError,
}: {
  readonly artwork: string | null;
  readonly previousArtwork: string | null;
  readonly failedCoverId: string | null;
  readonly coverIdentity: string | null;
  readonly shape: "vinyl" | "square";
  readonly onError: (coverIdentity: string | null) => void;
}) {
  const images: ReactNode[] = [];
  if (previousArtwork) {
    images.push(
      <img
        key={`previous:${previousArtwork}`}
        loading="lazy"
        decoding="async"
        className="ring-art is-crossfading-out"
        src={previousArtwork}
        alt=""
        aria-hidden="true"
      />,
    );
  }
  if (artwork) {
    images.push(
      <img
        key={artwork}
        loading="lazy"
        decoding="async"
        className={`ring-art${previousArtwork ? " is-crossfading-in" : ""}`}
        src={artwork}
        alt=""
        onError={() => onError(coverIdentity)}
      />,
    );
  } else {
    images.push(
      <div
        key={`fallback:${failedCoverId ?? "none"}`}
        className={`artwork-fallback ${shape === "vinyl" ? "vinyl-ring-fallback" : "square-cover-fallback"}`}
        data-testid="artwork-fallback"
        role="img"
        aria-label={shape === "vinyl" ? "无封面唱片标签" : "无封面方形封面"}
      >
        <Icon name="note" />
      </div>,
    );
  }
  return images;
}

function Tonearm() {
  return (
    <svg viewBox="0 0 620 260" role="presentation">
      <defs>
        <linearGradient id="tonearm-metal" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor="#e8eaee" />
          <stop offset="0.45" stopColor="#b7bcc6" />
          <stop offset="1" stopColor="#8d939f" />
        </linearGradient>
      </defs>
      <path
        className="tonearm-counterweight-arm"
        d="M95 62L49 35"
        fill="none"
        stroke="#41464f"
        strokeWidth="10"
        strokeLinecap="round"
      />
      <path
        d="M95 62L49 35"
        fill="none"
        stroke="url(#tonearm-metal)"
        strokeWidth="6"
        strokeLinecap="round"
      />
      <g className="tonearm-counterweight" transform="translate(49 35) rotate(30)">
        <rect
          x="-19"
          y="-11"
          width="38"
          height="22"
          rx="7"
          fill="#555b65"
          stroke="#a3a9b2"
          strokeWidth="1.5"
        />
        <path d="M-12 -8V8M-6 -9V9" stroke="#30353d" strokeWidth="2" opacity="0.72" />
        <rect
          x="13"
          y="-7"
          width="12"
          height="14"
          rx="4"
          fill="#c2c7ce"
          stroke="#737a84"
          strokeWidth="1.5"
        />
      </g>
      <path
        className="tonearm-arm"
        d="M95 62L298 169C312 177 322 180 338 180H390"
        fill="none"
        stroke="#444a53"
        strokeWidth="9"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M95 62L298 169C312 177 322 180 338 180H390"
        fill="none"
        stroke="url(#tonearm-metal)"
        strokeWidth="6"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        className="tonearm-arm-highlight"
        d="M95 62L298 169C312 177 322 180 338 180H390"
        fill="none"
        stroke="#ffffff"
        strokeOpacity="0.58"
        strokeWidth="1.3"
        strokeLinecap="round"
        strokeLinejoin="round"
        transform="translate(0 -1.5)"
      />
      <circle cx="95" cy="62" r="31" fill="#30353d" opacity="0.24" />
      <circle
        className="tonearm-pivot-center"
        cx="95"
        cy="62"
        r="26"
        fill="#424850"
        stroke="#20242a"
        strokeWidth="1.5"
      />
      <circle
        className="tonearm-pivot"
        cx="95"
        cy="62"
        r="23"
        fill="url(#tonearm-metal)"
        stroke="#858c96"
        strokeWidth="1.5"
      />
      <circle
        className="tonearm-hub"
        cx="95"
        cy="62"
        r="16"
        fill="#d5d9df"
        stroke="#9299a3"
        strokeWidth="1.5"
      />
      <circle cx="95" cy="62" r="10" fill="#737b86" />
      <circle cx="95" cy="62" r="6" fill="#eef0f3" />
      <path d="M92 62H98M95 59V65" stroke="#7a818a" strokeWidth="1.2" strokeLinecap="round" />
      <g className="tonearm-cartridge" transform="translate(390 180)">
        <path d="M0 -11H49L63 -6V6L49 11H0Z" fill="#292e36" stroke="#14181d" strokeWidth="1.5" />
        <path
          d="M7 -7H44"
          stroke="#828b96"
          strokeWidth="1.4"
          strokeLinecap="round"
          opacity="0.75"
        />
        <path
          d="M29 -4H45M29 4H45"
          stroke="#a2aab4"
          strokeWidth="2"
          strokeLinecap="round"
          opacity="0.72"
        />
        <path
          d="M48 -8Q66 -25 75 -12"
          fill="none"
          stroke="#7f8893"
          strokeWidth="3.5"
          strokeLinecap="round"
        />
        <rect
          x="15"
          y="9"
          width="30"
          height="16"
          rx="3"
          fill="#191d23"
          stroke="#59626d"
          strokeWidth="1.5"
        />
        <path
          className="tonearm-stylus"
          d="M30 25L27 32"
          stroke="#b4bcc5"
          strokeWidth="1.5"
          strokeLinecap="round"
        />
        <circle cx="27" cy="32" r="1.5" fill="#d8dde2" />
      </g>
    </svg>
  );
}

function artworkStyle(definition: ImmersiveArtworkDefinition): CSSProperties {
  return {
    "--artwork-stage-size": `${ARTWORK_SIZE_PX[definition.size]}px`,
  } as CSSProperties;
}

export function ImmersiveArtwork({
  songId,
  currentCoverKey = null,
  state,
}: {
  readonly songId: string | null;
  readonly currentCoverKey?: string | null;
  readonly state: SnapshotPlaybackState;
}) {
  const definition = useAppearance().theme.immersive.artwork;
  const coverKeys = useCoverKeys(songId ? [songId] : []);
  const [failedCoverId, setFailedCoverId] = useState<string | null>(null);
  const coverKey = songId ? (coverKeys.get(songId) ?? null) : currentCoverKey;
  const coverIdentity = songId ?? coverKey;
  const artwork = coverKey && failedCoverId !== coverIdentity ? assetUrl(coverKey, "detail") : null;
  useArtworkTint(coverKey, artwork, !!coverKey && failedCoverId !== coverIdentity);

  const [previousArtwork, setPreviousArtwork] = useState<string | null>(null);
  const lastArtworkRef = useRef<string | null>(null);
  useEffect(() => {
    if (!artwork) {
      if (lastArtworkRef.current && !prefersReducedMotion()) {
        setPreviousArtwork(lastArtworkRef.current);
        const timer = window.setTimeout(() => {
          setPreviousArtwork(null);
          lastArtworkRef.current = null;
        }, IMMERSIVE_EXIT_MS);
        return () => window.clearTimeout(timer);
      }
      setPreviousArtwork(null);
      lastArtworkRef.current = null;
      return;
    }
    const before = lastArtworkRef.current;
    lastArtworkRef.current = artwork;
    if (prefersReducedMotion() || !before || before === artwork) {
      setPreviousArtwork(null);
      return;
    }
    setPreviousArtwork(before);
    const timer = window.setTimeout(() => setPreviousArtwork(null), IMMERSIVE_EXIT_MS);
    return () => window.clearTimeout(timer);
  }, [artwork]);

  const currentPlaybackState = playbackState(state);
  const playing = currentPlaybackState === "playing";
  const layers = (
    <ArtworkLayers
      artwork={artwork}
      previousArtwork={previousArtwork}
      failedCoverId={failedCoverId}
      coverIdentity={coverIdentity}
      shape={definition.kind}
      onError={setFailedCoverId}
    />
  );

  return (
    <div
      className={`artwork-stage ${definition.kind}-stage`}
      id="now-playing-cover"
      data-testid="now-playing-cover"
      data-artwork-kind={definition.kind}
      data-artwork-size={definition.size}
      data-playback-state={currentPlaybackState}
      data-playing={playing}
      style={artworkStyle(definition)}
    >
      {definition.kind === "vinyl" ? (
        <>
          <div className="vinyl-ambient" aria-hidden="true" />
          <div className="vinyl-shadow" aria-hidden="true" />
          <div
            className={`playing-cover${playing ? " is-playing" : ""}${artwork ? "" : " vinyl-nocover"}`}
            data-playing={playing}
            data-concentric-grooves={definition.vinyl.details.concentricGrooves}
            data-track-separators={definition.vinyl.details.trackSeparators}
            data-rim={definition.vinyl.details.rim}
            data-sector-reflection={definition.vinyl.details.sectorReflection}
          >
            <div
              className="vinyl-ring"
              data-testid="vinyl-ring"
              data-cover-diameter-percent={definition.vinyl.geometry.coverDiameterPercent}
              style={{
                inset: `${definition.vinyl.geometry.ringInsetPercent}%`,
                animationDuration: `${definition.vinyl.rotation.durationMs}ms`,
              }}
            >
              {layers}
            </div>
            <div className="vinyl-spindle" aria-hidden="true" />
            {definition.vinyl.details.metallicTonearm ? (
              <div
                className="tonearm"
                data-testid="tonearm"
                aria-hidden="true"
                style={{ top: `${definition.vinyl.geometry.tonearmTopPercent}%` }}
              >
                <Tonearm />
              </div>
            ) : null}
          </div>
        </>
      ) : (
        <>
          <div className="square-shadow" aria-hidden="true" />
          <div
            className={`square-cover${playing ? " is-playing" : ""}`}
            data-testid="square-cover"
            data-playing={playing}
            style={{
              borderRadius: `${definition.cornerRadiusPx}px`,
              transform: `scale(${definition.playbackScale[currentPlaybackState]})`,
              transition: `${definition.scaleTransition.property} ${
                prefersReducedMotion()
                  ? definition.scaleTransition.reducedMotionDurationMs
                  : definition.scaleTransition.durationMs
              }ms ${definition.scaleTransition.easing}`,
            }}
          >
            {layers}
          </div>
        </>
      )}
    </div>
  );
}
