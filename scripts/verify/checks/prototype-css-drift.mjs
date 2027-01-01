#!/usr/bin/env node
// Generated stylesheet drift gate.
//
// `apps/desktop/src/styles/*.css` are generated from the prototypes by
// `scripts/extract-prototype-css.mjs`; hand-editing them silently diverges the
// app from its visual source of truth. This regenerates into a temporary
// directory and compares byte-for-byte, so any hand edit (or a prototype edit
// that was not followed by a regeneration) fails the gate.
//
// Fix: run `node scripts/extract-prototype-css.mjs` and commit the result.

import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const ROOT = resolve(
  fileURLToPath(new URL(".", import.meta.url)),
  "..",
  "..",
  "..",
);
const STYLES = resolve(ROOT, "apps", "desktop", "src", "styles");
const FILES = [
  "tokens.css",
  "shell.css",
  "library.css",
  "player.css",
  "responsive.css",
  "notch.css",
];
const TOKEN_GROUPS = {
  workspace: [
    "workspace-background",
    "bg",
    "surface",
    "surface-2",
    "panel-bg",
    "sidebar-bg",
  ],
  content: ["fg", "fg-2", "muted", "on-accent", "accent-on", "player-on"],
  accent: [
    "accent",
    "accent-hover",
    "accent-strong",
    "surface-warm",
    "focus-ring",
  ],
  border: ["border", "border-soft", "control-border"],
  material: [
    "surface-raised",
    "menu-material",
    "panel-material",
    "scrim",
    "shadow-menu",
    "shadow-modal",
  ],
  immersive: [
    "player-background",
    "player-glow",
    "player-glow-2",
    "player-tint",
    "player-on",
  ],
  lyrics: [
    "lyric-color",
    "lyric-current-color",
    "lyric-accent-color",
    "lyric-fill-color",
    "lyric-edge-mask",
    "lyric-size",
    "lyric-leading",
    "lyric-align",
    "lyric-weight",
    "lyric-current-size",
    "lyric-current-weight",
    "lyric-compact-max-width",
    "lyric-compact-size",
    "lyric-compact-current-size",
    "lyric-focus-size",
    "lyric-focus-current-size",
    "lyric-mobile-current-size",
    "lyric-fill-mode",
    "lyric-fill",
    "lyric-hover-alpha",
    "lyric-alpha-1",
    "lyric-alpha-2",
    "lyric-alpha-3",
    "lyric-alpha-4",
    "lyric-style-transition",
    "lyric-fill-transition",
    "lyric-fill-easing",
    "lyric-reduced-motion",
    "lyric-scroll-behavior",
  ],
};

function semanticTokenProblems() {
  const prototype = readFileSync(
    resolve(ROOT, "docs", "prototype", "echo-desktop-player.html"),
    "utf8",
  );
  const open = prototype.indexOf("<style>");
  const close = prototype.indexOf("</style>");
  if (open < 0 || close < 0) return ["prototype <style> block not found"];
  const prototypeCss = prototype.slice(open + "<style>".length, close);
  const generated = FILES.map((name) =>
    readFileSync(join(STYLES, name), "utf8"),
  ).join("\n");
  const tokens = readFileSync(join(STYLES, "tokens.css"), "utf8");
  const allCss = `${prototypeCss}\n${generated}`;
  const problems = [];

  if (/\bcobalt\b|\bturquoise\b/i.test(allCss)) {
    problems.push(
      "legacy cobalt/turquoise identifier remains in prototype or generated CSS",
    );
  }
  if (
    /data-echo-theme\s*=\s*["']?(?:coral|wine|green)|\.theme-swatch\.(?:cobalt|wine|green)/i.test(
      allCss,
    )
  ) {
    problems.push(
      "legacy coral/wine/green theme selector remains in prototype or generated CSS",
    );
  }
  if (/--p-[a-z0-9-]+/i.test(allCss)) {
    problems.push("legacy --p-* token definition or reference remains");
  }

  for (const [group, names] of Object.entries(TOKEN_GROUPS)) {
    for (const name of names) {
      if (!new RegExp(`--${name}\\s*:`).test(tokens)) {
        problems.push(`${group} token --${name} is not defined in tokens.css`);
      }
    }
  }

  // Physical vinyl materials are intentionally local constants. Other fixed
  // colors must be declared as custom properties in the semantic token layer.
  const vinylSelector =
    /^\.(?:theme-mini-vinyl|playing-cover|vinyl-ring|vinyl-spindle|tonearm)\b/;
  let vinylRule = false;
  for (const line of prototypeCss.split("\n")) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("--") || trimmed.startsWith("@property"))
      continue;
    const openBrace = trimmed.indexOf("{");
    if (openBrace >= 0)
      vinylRule = vinylSelector.test(trimmed.slice(0, openBrace).trim());
    if (!vinylRule && /#[0-9a-fA-F]{3,8}\b|\brgba?\(/.test(line)) {
      problems.push(
        `unclassified fixed color outside the token layer: ${trimmed}`,
      );
    }
    if (trimmed.includes("}")) vinylRule = false;
  }
  return problems;
}

const out = mkdtempSync(join(tmpdir(), "echo-prototype-css-"));
let failed = false;
try {
  const modernPrototype = "docs/prototype/echo-modern-ui.html";
  const tracked = spawnSync(
    "git",
    ["ls-files", "--error-unmatch", modernPrototype],
    { cwd: ROOT, encoding: "utf8" },
  );
  if (tracked.status !== 0) {
    failed = true;
    process.stderr.write(
      `FAIL prototype source: ${modernPrototype} is not tracked by Git\n${tracked.stderr}`,
    );
  } else {
    process.stdout.write(
      `ok prototype source: ${modernPrototype} is tracked by Git\n`,
    );
  }

  const run = spawnSync(
    "node",
    ["scripts/extract-prototype-css.mjs", `--out=${out}`],
    {
      cwd: ROOT,
      encoding: "utf8",
    },
  );
  if (run.status !== 0) {
    process.stderr.write(
      `FAIL prototype css drift: extraction failed\n${run.stderr}${run.stdout}`,
    );
    process.exit(1);
  }

  const drifted = [];
  for (const name of FILES) {
    let committed;
    try {
      committed = readFileSync(join(STYLES, name), "utf8");
    } catch {
      drifted.push(`${name} (missing)`);
      continue;
    }
    const generated = readFileSync(join(out, name), "utf8");
    if (committed !== generated) drifted.push(name);
  }

  if (drifted.length) {
    failed = true;
    process.stderr.write(
      `FAIL prototype css drift: ${drifted.join(", ")} differ from the prototypes.\n` +
        "Run `node scripts/extract-prototype-css.mjs` and commit the regenerated files; " +
        "do not hand-edit apps/desktop/src/styles/*.css.\n",
    );
  } else {
    process.stdout.write(
      `ok prototype css drift: ${FILES.length} generated stylesheets match the prototypes\n`,
    );
  }

  const tokenProblems = semanticTokenProblems();
  if (tokenProblems.length) {
    failed = true;
    process.stderr.write(
      `FAIL prototype semantic tokens:\n- ${tokenProblems.join("\n- ")}\n`,
    );
  } else {
    const groups = Object.keys(TOKEN_GROUPS).join(", ");
    process.stdout.write(
      `ok prototype semantic tokens: ${groups}; no legacy selectors, --p-* residue, or unclassified fixed colors\n`,
    );
  }
} finally {
  rmSync(out, { recursive: true, force: true });
}

if (failed) process.exit(1);
