import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { describe, expect, it } from "vitest";

const style = (name: string) => readFileSync(resolve(process.cwd(), "src/styles", name), "utf8");
const tokens = style("tokens.css");
const player = style("player.css");
const responsive = style("responsive.css");
const liveHost = style("live-host.css");

describe("lyric visual CSS contracts", () => {
  it("uses declared alignment and wrapping without horizontal overflow", () => {
    expect(player).toMatch(
      /\.lyric-line\s*\{[^}]*min-width:\s*0;[^}]*max-width:\s*100%;[^}]*text-align:\s*var\(--lyric-align\)[^}]*white-space:\s*normal;[^}]*overflow-wrap:\s*anywhere;/s,
    );
    expect(player).toContain("font-size: var(--lyric-size)");
    expect(player).toContain("font-weight: var(--lyric-weight)");
    expect(player).toContain("line-height: var(--lyric-leading)");
    expect(liveHost).toMatch(
      /\.now-playing-popover \.lyrics\s*\{[^}]*overflow-x:\s*hidden;[^}]*text-align:\s*var\(--lyric-align\)/s,
    );
    expect(liveHost).toMatch(
      /\.now-playing-popover \.lyrics-track\s*\{[^}]*min-width:\s*0;[^}]*max-width:\s*100%/s,
    );
  });

  it("restores the declared foreground on hover and keyboard focus", () => {
    expect(player).toContain(
      ".lyric-line:not(.is-current):hover, .lyric-line:not(.is-current):focus-visible { color: color-mix(in oklab, var(--lyric-current-color) var(--lyric-hover-alpha), transparent); }",
    );
    expect(tokens).toContain("--lyric-hover-alpha: 100%");
  });

  it("maps accent through semantic data and exposes only four distance selectors", () => {
    expect(player).toContain(
      'html[data-lyric-current-style="accent"] .lyric-line.is-current { color: var(--lyric-accent-color); }',
    );
    const accentScope =
      tokens.match(
        /html\[data-lyric-current-style="accent"\] body\.player-mode-open\s*\{[^}]*\}/,
      )?.[0] ?? "";
    expect(accentScope).toContain("--lyric-fill-color: var(--lyric-accent-color)");
    expect(accentScope).not.toContain("--lyric-current-color:");
    const distances = Array.from(
      player.matchAll(/\.lyric-line\[data-lyric-distance="(\d+)"\]/g),
      (match) => match[1],
    );
    expect(distances).toEqual(["1", "2", "3", "4"]);
    for (const distance of [1, 2, 3, 4]) {
      expect(player).toContain(
        `.lyric-line[data-lyric-distance="${distance}"] { --lyric-line-alpha: var(--lyric-alpha-${distance}); }`,
      );
    }
  });

  it("uses layout and motion declarations without fixed live-host typography", () => {
    expect(responsive).toContain("font-size: var(--lyric-compact-size)");
    expect(responsive).toContain("font-size: var(--lyric-compact-current-size)");
    expect(responsive).toContain("font-size: var(--lyric-mobile-current-size)");
    expect(player).toContain("font-size: var(--lyric-focus-size)");
    expect(player).toContain("font-size: var(--lyric-focus-current-size)");
    expect(player).toContain("font-size var(--lyric-style-transition) var(--ease)");
    expect(player).toContain(
      "transition: --lyric-fill var(--lyric-fill-transition) var(--lyric-fill-easing);",
    );
    expect(player).toContain(
      'html[data-lyric-fill="estimatedCharacters"] .lyric-line.is-current .lyric-char',
    );
    const lineFill = player.match(
      /html\[data-lyric-fill="line"\] \.lyric-line\.is-current\s*\{([^}]+)\}/,
    )?.[1];
    expect(lineFill).toContain("background-image: linear-gradient");
    expect(lineFill).toContain("--lyric-fill var(--lyric-fill-transition)");
    expect(lineFill).toContain("font-size var(--lyric-style-transition)");
    expect(player).toContain(
      '.lyric-line.is-current .lyric-char, html[data-lyric-fill="line"] .lyric-line.is-current { background-image: none; color: CanvasText; -webkit-text-fill-color: CanvasText; }',
    );
    expect(responsive).toContain("transition-duration: var(--lyric-reduced-motion) !important;");
    expect(liveHost).toContain("transition-duration: var(--lyric-reduced-motion) !important;");
    expect(liveHost).not.toMatch(
      /\.lyric-line[^{]*\{[^}]*(?:font-size:\s*(?:\d|var\(--text)|line-height:\s*2\.|font-weight:\s*650)/s,
    );
  });

  it("lets declared fade tokens override standalone light/dark fallbacks", () => {
    for (const distance of [1, 2, 3, 4]) {
      expect(tokens).toContain(`--lyric-alpha-${distance}: var(--lyric-theme-alpha-${distance},`);
    }
    expect(tokens).toContain("--lyric-edge-mask: var(--lyric-theme-edge-mask,");
    expect(liveHost).toContain("mask-image: var(--lyric-edge-mask);");
    expect(liveHost).toContain("scroll-behavior: var(--lyric-scroll-behavior);");
  });
});
