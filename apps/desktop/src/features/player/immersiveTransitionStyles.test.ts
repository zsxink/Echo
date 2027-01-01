/**
 * Issue #85 — static assertions for the stylesheet half of the transition.
 *
 * The component tests prove the state machine; these read the shipped CSS and
 * pin the contract the visuals depend on: the exit token exists, both phase
 * selectors and the FLIP variables are present, the focus layout fades instead
 * of using `display:none`, and reduced motion is handled in CSS as well as in
 * JavaScript. Generated stylesheets are still checked byte-for-byte against the
 * prototype by `scripts/verify/checks/prototype-css-drift.mjs`; this file only
 * makes sure the app-owned layer did not drift from the design.
 */

import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { describe, expect, it } from "vitest";

import { IMMERSIVE_EXIT_MS, IMMERSIVE_OPEN_MS } from "./useImmersiveTransition";

const read = (file: string) => readFileSync(resolve(process.cwd(), "src/styles", file), "utf8");

const tokenMs = (css: string, name: string) => {
  const match = css.match(new RegExp(`${name}:\\s*(\\d+)ms`));
  expect(match, `${name} must be declared in ms`).not.toBeNull();
  return Number(match?.[1]);
};

describe("immersive transition styles", () => {
  it("publishes the exit token in the generated tokens", () => {
    expect(read("tokens.css")).toMatch(/--motion-exit:\s*180ms/);
    expect(read("tokens.css")).toMatch(/--motion-base:\s*220ms/);
  });

  it("keeps the JS phase durations equal to the generated motion tokens", () => {
    const tokens = read("tokens.css");
    expect(IMMERSIVE_OPEN_MS).toBe(tokenMs(tokens, "--motion-base"));
    expect(IMMERSIVE_EXIT_MS).toBe(tokenMs(tokens, "--motion-exit"));
  });

  it("styles both painted phases and both FLIP variable families", () => {
    const player = read("player.css");
    expect(player).toContain(".immersive.is-entering");
    expect(player).toContain(".immersive.is-exiting");
    const liveHost = read("live-host.css");
    expect(liveHost).toContain('.now-playing-popover[data-phase="opening"]');
    expect(liveHost).toContain('.now-playing-popover[data-phase="closing"]');
    expect(liveHost).toContain(".now-playing-popover[data-measuring]");
    expect(liveHost).toContain("--flip-x");
    expect(liveHost).toContain("--flip-exit-x");
    expect(liveHost).toMatch(/-motion-exit/);
  });

  it("only animates transform/opacity for the surface and cover", () => {
    const player = read("player.css");
    const entering = player.match(/^\.immersive\.is-entering \{.*\}$/m)?.[0] ?? "";
    const exiting = player.match(/^\.immersive\.is-exiting \{.*\}$/m)?.[0] ?? "";
    for (const phase of [entering, exiting]) {
      expect(phase).toContain("opacity");
      expect(phase).toContain("transform");
      expect(phase).not.toMatch(/filter|height|font-size/);
    }
    const square = player.match(/^\.square-cover \{[\s\S]*?^\}/m)?.[0] ?? "";
    expect(square).toContain("transition: transform");
    expect(square).not.toMatch(/transition:[^;]*(?:height|font-size|filter)/);
  });

  it("hides the focused metadata by visibility/opacity, never display:none", () => {
    const player = read("player.css");
    const focusRule =
      player.match(/body\.lyrics-focus-open \.now-playing-info\s*\{([\s\S]*?)\}/)?.[1] ?? "";
    expect(focusRule).not.toBe("");
    expect(focusRule).not.toContain("display: none");
    expect(focusRule).toContain("visibility: hidden");
    expect(focusRule).toContain("opacity: 0");
    expect(focusRule).toContain("transition");
  });

  it("drives the colour variables at the entry/exit rhythm and clamps reduce", () => {
    const artwork = read("artwork.css");
    expect(artwork).toContain("body.player-mode-open.player-mode-entering");
    expect(artwork).toContain("body.player-mode-open.player-mode-closing");
    expect(artwork).toMatch(/--player-tint var\(--motion-base\)/);
    expect(artwork).toMatch(/--player-tint var\(--motion-exit\)/);
    const reduce =
      artwork.match(/@media \(prefers-reduced-motion: reduce\) \{[\s\S]*?\}\s*\}/)?.[0] ?? "";
    expect(reduce).toContain("body.player-mode-open.player-mode-entering");
    expect(reduce).toContain("body.player-mode-open.player-mode-closing");
  });

  it("keeps the current player palette through the exit without an early theme reset", () => {
    const artwork = read("artwork.css");
    const closing =
      artwork.match(/body\.player-mode-open\.player-mode-closing \{([\s\S]*?)\}/)?.[1] ?? "";
    expect(closing).toContain("--player-background var(--motion-exit)");
    expect(closing).toContain("--player-glow-2 var(--motion-exit)");
    expect(closing).toContain("--player-on var(--motion-exit)");
    expect(closing).toContain("--player-accent var(--motion-exit)");
    expect(artwork).not.toContain("player-mode-closing:not(.player-mode-dark)");
    expect(artwork).not.toContain("--player-tint: var(--accent)");
    expect(artwork).not.toContain("--player-on: var(--fg)");
    expect(artwork).not.toContain(".playerbar");
  });

  it("crossfades the record label without animating layout", () => {
    const extras = read("app-extras.css");
    expect(extras).toContain(".ring-art.is-crossfading-in");
    expect(extras).toContain("@keyframes ring-art-in");
    const keyframes = extras.match(/@keyframes ring-art-in \{([\s\S]*?)\}/)?.[1] ?? "";
    expect(keyframes).toContain("opacity");
    expect(keyframes).not.toMatch(/height|width|font-size/);
    expect(extras).toMatch(
      /@media \(prefers-reduced-motion: reduce\) \{[\s\S]*?\.ring-art\.is-crossfading-in[\s\S]*?animation: none/,
    );
  });

  it("keeps the record rotation exempt under reduced motion", () => {
    expect(read("responsive.css")).toMatch(
      /prefers-reduced-motion: reduce[\s\S]*?\.playing-cover\.is-playing \.vinyl-ring \{\s*animation: record-spin 12s linear infinite !important;\s*\}/,
    );
  });
});
