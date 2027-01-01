import type { BuiltInThemeDefinition } from "../settings";

/**
 * Geometry-affecting appearance fields shared by lyrics measurement, current-line
 * alignment and cover FLIP. Playback scale and colour-only declarations are
 * deliberately outside this value.
 */
export function immersiveGeometrySignature(theme: BuiltInThemeDefinition): string {
  const { artwork } = theme.immersive;
  const { lyrics } = theme;
  return JSON.stringify({
    artwork: {
      kind: artwork.kind,
      size: artwork.size,
    },
    typography: {
      fontSizePx: lyrics.fontSizePx,
      fontWeight: lyrics.fontWeight,
      currentFontSizePx: lyrics.currentFontSizePx,
      currentFontWeight: lyrics.currentFontWeight,
      lineHeight: lyrics.lineHeight,
      alignment: lyrics.alignment,
      currentStyle: lyrics.currentStyle,
      compact: {
        maxWidthPx: lyrics.compact.maxWidthPx,
        fontSizePx: lyrics.compact.fontSizePx,
        currentFontSizePx: lyrics.compact.currentFontSizePx,
      },
      focus: {
        fontSizePx: lyrics.focus.fontSizePx,
        currentFontSizePx: lyrics.focus.currentFontSizePx,
      },
      styleTransitionMs: lyrics.motion.styleTransitionMs,
      reducedMotionTransitionMs: lyrics.motion.reducedMotion.transitionMs,
    },
  });
}
