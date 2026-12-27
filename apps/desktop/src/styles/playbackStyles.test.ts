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
    const overlay = player.match(/^\.playing-cover::after \{.*\}$/m);
    expect(overlay, "the record overlay rule must exist").not.toBeNull();
    expect(overlay?.[0]).toContain("conic-gradient");
    expect(overlay?.[0]).not.toContain("mix-blend-mode");
  });

  it("drives the progress fill through the ticker's custom property", () => {
    expect(read("player.css")).toContain(
      ".progress-fill { left: 0; width: 100%; background: var(--accent); transform: scaleX(var(--play-progress, 0));",
    );
    expect(read("notch.css")).toContain(
      ".panel-progress .progress-fill { left: 0; width: 100%; background: var(--accent); transform: scaleX(var(--play-progress, 0));",
    );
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
      expect(css).toContain("@keyframes playing-bars { to { transform: scaleY(.38); } }");
    }
  });
});
