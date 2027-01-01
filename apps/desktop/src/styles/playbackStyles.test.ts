/**
 * The playback styles must stay on the compositor's fast path (design §2.3).
 *
 * The record ring used to sit under a `mix-blend-mode: screen` ancestor. A
 * blend mode takes the subtree out of the compositor's fast path, so the
 * clipped cover had to be re-rasterized on every frame of the rotation — the
 * direct cause of the continuous `computeCompositingRequirements` work in the
 * renderer. These assertions read the shipped stylesheets and keep the blend
 * mode out.
 *
 * The stylesheets are generated from the prototypes; the byte-for-byte drift
 * against them is checked by `scripts/verify/checks/prototype-css-drift.mjs`.
 * This file only pins the contract the rendering depends on.
 */

import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { describe, expect, it } from "vitest";

const read = (file: string) => readFileSync(resolve(process.cwd(), "src/styles", file), "utf8");

const generated = ["player.css", "library.css", "notch.css"];

describe("playback compositor styles", () => {
  it("keeps every blend mode out of the playback stylesheets", () => {
    for (const file of generated) {
      expect(read(file), `${file} must not use mix-blend-mode`).not.toContain("mix-blend-mode");
    }
  });

  it("draws the record's light streaks with a static gradient", () => {
    const player = read("player.css");
    const overlay = player.match(/^\.playing-cover::before \{[\s\S]*?^\}/m);
    expect(overlay, "the record overlay rule must exist").not.toBeNull();
    expect(overlay?.[0]).toContain("conic-gradient");
    expect(overlay?.[0]).not.toContain("mix-blend-mode");
  });

  it("drives the progress fill through the ticker's custom property", () => {
    const progress = read("player.css").match(/^\.progress-fill \{.*\}$/m)?.[0] ?? "";
    expect(progress).toContain("width: var(--play-progress)");
    expect(progress).toContain("background: var(--accent)");
    expect(read("notch.css")).toContain(
      ".panel-progress .progress-fill { left: 0; width: 100%; background: var(--accent); transform: scaleX(var(--play-progress, 0));",
    );
    expect(read("app-extras.css")).toContain("transform: scaleX(var(--play-progress, 0));");
  });

  it("keeps the progress thumb on the shared 10px accent contract", () => {
    const player = read("player.css");
    const thumb = player.match(/^\.progress-thumb-dot \{[\s\S]*?^\}/m)?.[0] ?? "";
    expect(thumb).toContain("width: 10px");
    expect(thumb).toContain("height: 10px");
    expect(thumb).toContain("background: var(--accent)");
    expect(thumb).toContain("opacity: 0");
    expect(player).toContain(".progress-line:hover .progress-thumb-dot");
    expect(read("app-extras.css")).not.toContain(".progress-thumb");
  });

  it("keeps volume and disabled/focus/system-state slider behavior intact", () => {
    const player = read("player.css");
    const thumb = player.match(/^\.volume-thumb \{[\s\S]*?^\}/m)?.[0] ?? "";
    const fill = player.match(/^\.volume-fill \{.*\}$/m)?.[0] ?? "";
    expect(fill).toContain("background: var(--accent)");
    expect(thumb).toContain("width: 10px");
    expect(thumb).toContain("height: 10px");
    expect(thumb).toContain("background: var(--accent)");
    expect(thumb).toContain("opacity: 0");
    expect(thumb).toContain("pointer-events: none");
    expect(thumb).toContain("box-shadow: var(--shadow-thumb)");
    expect(read("tokens.css")).toContain("--shadow-thumb: 0 1px 4px rgba(0, 0, 0, 0.25)");
    expect(player).toContain(".volume-line:hover .volume-thumb");
    expect(player).toContain(".volume-line:focus-within .volume-thumb");
    expect(player).toContain(".progress-line:focus-within .progress-thumb-dot");
    expect(player).toContain(".progress-line:has(input:disabled) .progress-thumb-dot");
    expect(player).toContain("@media (forced-colors: active)");
    expect(player).toContain(".progress-thumb-dot, .volume-thumb { background: Highlight");
    expect(read("responsive.css")).toContain("@media (prefers-reduced-motion: reduce)");
    expect(read("responsive.css")).toContain("transition-duration: 1ms !important");
  });

  it("shares one safe player scope across immersion, the bar and queue", () => {
    const tokens = read("tokens.css");
    const scope = tokens.match(/^body\.player-mode-open \{[\s\S]*?^\}/m)?.[0] ?? "";
    for (const declaration of [
      "--accent: var(--player-accent)",
      "--accent-hover: var(--player-accent-hover)",
      "--accent-strong: var(--player-accent-strong)",
      "--accent-strong-hover: var(--player-accent-strong-hover)",
      "--on-accent: var(--player-on-accent)",
      "--accent-on: var(--player-on-accent)",
      "--focus-ring: 0 0 0 3.5px var(--player-accent-strong)",
      "--playback-mode-fg: var(--player-on)",
    ]) {
      expect(scope).toContain(declaration);
    }
    expect(scope).not.toContain("--workspace-background:");
    expect(scope).not.toContain("--bg:");

    const live = read("live-host.css");
    const surface = live.match(/^\.now-playing-popover::before \{[\s\S]*?^\}/m)?.[0] ?? "";
    expect(surface).toContain("var(--player-glow)");
    expect(surface).toContain("var(--player-glow-2)");
    expect(surface).toContain("var(--player-tint)");
    expect(live).toContain("background: var(--player-background)");
    expect(live).toContain("color: var(--player-on)");
    const currentLyrics = live.match(
      /^body\.player-mode-open \.now-playing-popover \.lyrics \{[\s\S]*?^\}/m,
    )?.[0];
    expect(currentLyrics).toContain("mask-image: var(--lyric-edge-mask)");
    expect(currentLyrics).toContain("-webkit-mask-image: var(--lyric-edge-mask)");

    const player = read("player.css");
    expect(player).toContain("body.player-mode-open .playerbar");
    expect(player).toContain("body.player-mode-open .dock-panel");
    expect(player).toContain("body.player-mode-open .playerbar .progress-fill");
    expect(player).toContain("body.player-mode-open .playerbar .volume-fill");
    expect(player).toContain("background: var(--accent-strong)");
    expect(player).toContain("background: var(--accent)");

    const artwork = read("artwork.css");
    for (const property of [
      "--player-background",
      "--player-glow",
      "--player-glow-2",
      "--player-tint",
      "--player-on",
      "--player-accent",
      "--player-accent-hover",
      "--player-accent-strong",
      "--player-accent-strong-hover",
      "--player-on-accent",
    ]) {
      expect(artwork).toContain(property);
    }
    expect(artwork).not.toContain("--workspace-background:");
    expect(artwork).not.toContain("--bg:");
  });

  it("keeps the playing bars free of filters and blends", () => {
    for (const file of ["library.css", "notch.css"]) {
      const css = read(file);
      for (const rule of css.match(/^\.playing-bars[^{]*\{[^}]*\}$/gm) ?? []) {
        expect(rule, `${file}: ${rule}`).not.toContain("filter");
        expect(rule, `${file}: ${rule}`).not.toContain("mix-blend-mode");
      }
      // The bars are animated with a transform only, so the compositor can
      // move them without re-rasterizing.
      expect(css).toContain(
        file === "library.css" ? "@keyframes eq-bounce" : "@keyframes playing-bars",
      );
      expect(css).toContain("transform: scaleY");
    }
  });
});
