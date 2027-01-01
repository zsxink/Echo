import { describe, expect, it } from "vitest";

import { resolveBuiltInTheme, type BuiltInThemeDefinition } from "../settings";
import { immersiveGeometrySignature } from "./immersiveGeometry";

const base = resolveBuiltInTheme("echo-vinyl");

function withLyrics(lyrics: Partial<BuiltInThemeDefinition["lyrics"]>): BuiltInThemeDefinition {
  return { ...base, lyrics: { ...base.lyrics, ...lyrics } };
}

describe("immersiveGeometrySignature", () => {
  it("includes artwork kind and size", () => {
    expect(immersiveGeometrySignature(resolveBuiltInTheme("echo-square"))).not.toBe(
      immersiveGeometrySignature(base),
    );
    expect(
      immersiveGeometrySignature({
        ...base,
        immersive: {
          ...base.immersive,
          artwork: { ...base.immersive.artwork, size: "large" },
        },
      }),
    ).not.toBe(immersiveGeometrySignature(base));
  });

  it.each([
    ["fontSizePx", { fontSizePx: 19 }],
    ["fontWeight", { fontWeight: 600 }],
    ["currentFontSizePx", { currentFontSizePx: 25 }],
    ["currentFontWeight", { currentFontWeight: 700 }],
    ["lineHeight", { lineHeight: 1.5 }],
    ["alignment", { alignment: "center" }],
    ["currentStyle", { currentStyle: "bold" }],
    ["compact", { compact: { maxWidthPx: 1000, fontSizePx: 17, currentFontSizePx: 22 } }],
    ["focus", { focus: { fontSizePx: 21, currentFontSizePx: 30 } }],
  ] as const)("includes typography field %s", (_field, lyrics) => {
    expect(immersiveGeometrySignature(withLyrics(lyrics))).not.toBe(
      immersiveGeometrySignature(base),
    );
  });

  it("includes typography transition timing that controls stable geometry", () => {
    expect(
      immersiveGeometrySignature(
        withLyrics({
          motion: { ...base.lyrics.motion, styleTransitionMs: 300 },
        }),
      ),
    ).not.toBe(immersiveGeometrySignature(base));
    expect(
      immersiveGeometrySignature(
        withLyrics({
          motion: {
            ...base.lyrics.motion,
            reducedMotion: { ...base.lyrics.motion.reducedMotion, transitionMs: 1 },
          },
        }),
      ),
    ).not.toBe(immersiveGeometrySignature(base));
  });

  it("excludes playback scale, artwork details and colour-only fields", () => {
    const changed = {
      ...base,
      workspace: {
        ...base.workspace,
        colors: { ...base.workspace.colors, accent: "#123456" },
      },
      immersive: {
        ...base.immersive,
        background: { ...base.immersive.background, mode: "fixed" },
        artwork: {
          ...base.immersive.artwork,
          cornerRadiusPx: 32,
          playbackScale: { playing: 1, paused: 0.5, stopped: 0.75, idle: 0.5 },
        },
      },
      lyrics: {
        ...base.lyrics,
        fill: "none",
        distanceFade: false,
        edgeFade: false,
      },
    } satisfies BuiltInThemeDefinition;

    expect(immersiveGeometrySignature(changed)).toBe(immersiveGeometrySignature(base));
  });
});
