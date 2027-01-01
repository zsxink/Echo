import { useEffect, useState } from "react";

import { loadArtworkPalette, type ArtworkPalette } from "./artworkPalette";

const properties = [
  "--player-tint",
  "--player-background",
  "--player-glow",
  "--player-glow-2",
  "--player-on",
  "--player-accent",
  "--player-accent-hover",
  "--player-accent-strong",
  "--player-accent-strong-hover",
  "--player-on-accent",
] as const;

/**
 * Why the immersive surface ended up without a cover colour, published on
 * `<body data-artwork-tint>`.
 *
 * The generated tokens and `artwork.css` provide safe fallbacks, so a broken
 * extraction must not silently masquerade as a song with no embedded artwork.
 * The extraction reads pixels through a canvas: a refused cross-origin grant
 * (`cover://` is a different origin from the `tauri://localhost` document) can
 * make the image load fail and return a `null` palette. Recording the outcome
 * turns that degradation into a fact the browser suite can assert and a person
 * can read off DevTools.
 *
 * `<body>` already carries this kind of observability contract for the shell
 * (`data-playing`, `data-empty`, `data-focus` — all asserted in
 * `e2e/run-e2e.mjs`); this is the same contract for the tint.
 */
export type ArtworkTintOutcome = "cover" | "none" | "fallback";

/**
 * Drop the artwork colours and forget the outcome — the immersive surface is
 * closed, so there is no tint state to report. (The keyed track surface calls
 * this on unmount and the outer player calls it when the mode closes.)
 */
export function clearArtworkTint(): void {
  for (const property of properties) document.body.style.removeProperty(property);
  delete document.body.dataset.artworkTint;
}

/**
 * Fall back to the theme, recording which kind of fallback this is:
 * `"none"` for a song with no embedded artwork (the designed default),
 * `"fallback"` for artwork that was there but produced no palette.
 */
function fallBackToTheme(outcome: Exclude<ArtworkTintOutcome, "cover">): void {
  clearArtworkTint();
  document.body.dataset.artworkTint = outcome;
}

function applyPalette(
  palettes: ArtworkPalette | null,
  outcome: Exclude<ArtworkTintOutcome, "cover">,
): void {
  if (!palettes) return fallBackToTheme(outcome);
  // The production host still publishes light tokens. Returning both variants
  // keeps background selection and the other surfaces available to task 6.3.
  const palette = palettes.light;
  for (const [index, color] of [
    palette.tint,
    palette.background,
    palette.glow,
    palette.glow2,
    palette.on,
    palette.accents.accent,
    palette.accents.accentHover,
    palette.accents.accentStrong,
    palette.accents.accentStrongHover,
    palette.accents.onAccent,
  ].entries()) {
    document.body.style.setProperty(properties[index], color);
  }
  document.body.dataset.artworkTint = "cover";
}

/** Keep the previous color while a new cover resolves; only the current track
 * may publish. The outer player owns cleanup so keyed lyric remounts do not
 * reset the color or interrupt the body's CSS transition.
 *
 * `pending` means "this song's artwork may still arrive" — the metadata or the
 * cover key has not landed yet. The colour is deliberately *not* cleared in
 * that window (the previous track's tint would flash back to the theme on
 * every song change), so a cover that never resolves is reported as
 * `"fallback"` by the timeout rather than as `"none"`. */
export function useArtworkTint(
  key: string | null,
  url: string | null,
  pending: boolean,
): ArtworkPalette | null {
  const [palettes, setPalettes] = useState<ArtworkPalette | null>(null);
  useEffect(() => {
    let cancelled = false;
    const publish = (
      next: ArtworkPalette | null,
      outcome: Exclude<ArtworkTintOutcome, "cover">,
    ) => {
      if (cancelled) return;
      setPalettes(next);
      applyPalette(next, outcome);
    };
    const timeout = window.setTimeout(() => publish(null, "fallback"), 3000);
    if (key && url) {
      void loadArtworkPalette(key, url).then((next) => {
        if (cancelled) return;
        window.clearTimeout(timeout);
        // A `null` palette here is artwork that *could not be read* (decode
        // error, tainted canvas, refused origin, timeout), never a song
        // without artwork — that case does not reach this branch.
        publish(next, "fallback");
      });
    } else if (!pending) {
      window.clearTimeout(timeout);
      publish(null, "none");
    }
    return () => {
      cancelled = true;
      window.clearTimeout(timeout);
    };
  }, [key, url, pending]);
  return palettes;
}
