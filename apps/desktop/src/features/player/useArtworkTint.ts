import { useLayoutEffect, useMemo, useState } from "react";

import { calculateThemeTokens, type CalculatedImmersivePalette } from "../../styles/themeTokens";
import { useAppearance } from "../settings";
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

/** Why the immersive surface has no cover colour, published on `<body>`. */
export type ArtworkTintOutcome = "cover" | "none" | "fallback";

type FallbackOutcome = Exclude<ArtworkTintOutcome, "cover">;

interface ArtworkResolution {
  readonly palettes: ArtworkPalette | null;
  readonly outcome: FallbackOutcome | null;
}

export function clearArtworkTint(): void {
  for (const property of properties) document.body.style.removeProperty(property);
  delete document.body.dataset.artworkTint;
}

function paletteFromTokens(tokens: Readonly<Record<string, string>>): CalculatedImmersivePalette {
  return {
    tint: tokens["--player-tint"],
    background: tokens["--player-background"],
    glow: tokens["--player-glow"],
    glow2: tokens["--player-glow-2"],
    on: tokens["--player-on"],
    accents: {
      accent: tokens["--player-accent"],
      accentHover: tokens["--player-accent-hover"],
      accentStrong: tokens["--player-accent-strong"],
      accentStrongHover: tokens["--player-accent-strong-hover"],
      onAccent: tokens["--player-on-accent"],
    },
  };
}

function applyPalette(
  palette: CalculatedImmersivePalette,
  outcome: ArtworkTintOutcome | null,
): void {
  const colors = [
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
  ];
  for (const [index, color] of colors.entries()) {
    document.body.style.setProperty(properties[index], color);
  }
  if (outcome) document.body.dataset.artworkTint = outcome;
  else delete document.body.dataset.artworkTint;
}

/** Keep the previous colour while a new cover resolves; only the current track
 * may publish. The outer player owns final cleanup so the exit stays coloured.
 * Background preference changes select an existing variant without reloading. */
export function useArtworkTint(
  key: string | null,
  url: string | null,
  pending: boolean,
): ArtworkPalette | null {
  const { theme, immersiveBackgroundStyle } = useAppearance();
  const mode = theme.immersive.background.mode;
  const [resolution, setResolution] = useState<ArtworkResolution>({
    palettes: null,
    outcome: null,
  });

  useLayoutEffect(() => {
    let cancelled = false;
    const publish = (palettes: ArtworkPalette | null, outcome: FallbackOutcome) => {
      if (!cancelled) setResolution({ palettes, outcome });
    };

    if (mode === "fixed")
      return () => {
        cancelled = true;
      };

    const timeout = window.setTimeout(() => publish(null, "fallback"), 3000);
    if (key && url) {
      void loadArtworkPalette(key, url).then((palettes) => {
        if (cancelled) return;
        window.clearTimeout(timeout);
        publish(palettes, "fallback");
      });
    } else if (!pending) {
      window.clearTimeout(timeout);
      publish(null, "none");
    }
    return () => {
      cancelled = true;
      window.clearTimeout(timeout);
    };
  }, [key, url, pending, mode]);

  const themeTokens = useMemo(
    () => calculateThemeTokens(theme, immersiveBackgroundStyle),
    [theme, immersiveBackgroundStyle],
  );
  useLayoutEffect(() => {
    if (mode !== "fixed" && !resolution.palettes && resolution.outcome === null) return;
    const artworkPalettes = mode === "fixed" ? null : resolution.palettes;
    const palette = artworkPalettes?.[immersiveBackgroundStyle] ?? paletteFromTokens(themeTokens);
    const outcome = mode === "fixed" ? "none" : artworkPalettes ? "cover" : resolution.outcome;
    applyPalette(palette, outcome);
  }, [immersiveBackgroundStyle, mode, resolution, themeTokens]);

  return mode === "fixed" ? null : resolution.palettes;
}
