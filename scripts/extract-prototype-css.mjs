#!/usr/bin/env node
// Lift the prototypes' <style> blocks verbatim into the desktop app's
// stylesheet layer, split by region so each file stays reviewable.
//
// Two visual sources of truth:
//   · `docs/prototype/echo-desktop-player.html` → tokens/shell/library/player/
//     responsive, sliced by stable `@product-css:*` comment anchors.
//   · `docs/prototype/echo-macos-notch-player.html` → the macOS notch player
//     window (`notch.css`). That prototype also carries an acceptance harness
//     and a simulated desktop, so only the block between its
//     `@notch-product:start` / `@notch-product:end` markers is copied.
//
// This script guarantees the app ships the *same declarations* (no hand
// transcription drift). Re-run it after editing either prototype.
//
//   node scripts/extract-prototype-css.mjs [--out=<dir>]
//
// `--out` exists for the drift gate (`scripts/verify/checks/prototype-css-
// drift.mjs`), which regenerates into a temporary directory and compares.

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(fileURLToPath(new URL(".", import.meta.url)), "..");
const SRC = resolve(ROOT, "docs", "prototype", "echo-desktop-player.html");
const NOTCH_SRC = resolve(ROOT, "docs", "prototype", "echo-macos-notch-player.html");
const outArg = process.argv.find((arg) => arg.startsWith("--out="));
const OUT_DIR = outArg
  ? resolve(outArg.slice("--out=".length))
  : resolve(ROOT, "apps", "desktop", "src", "styles");

const html = readFileSync(SRC, "utf8");
const open = html.indexOf("<style>");
const close = html.indexOf("</style>");
if (open < 0 || close < 0) {
  process.stderr.write("prototype <style> block not found\n");
  process.exit(1);
}
const css = html.slice(open + "<style>".length, close);
const lines = css.split("\n");

const REGION_NAMES = ["tokens", "shell", "library", "player", "responsive"];

function markerLine(name) {
  const marker = `/* @product-css:${name} */`;
  const matches = lines.flatMap((line, index) => (line.trim() === marker ? [index] : []));
  if (matches.length !== 1) {
    throw new Error(`expected exactly one ${marker} anchor, found ${matches.length}`);
  }
  return matches[0];
}

const starts = REGION_NAMES.map(markerLine);
for (let index = 1; index < starts.length; index += 1) {
  if (starts[index] <= starts[index - 1]) {
    throw new Error(`@product-css anchors are out of order: ${REGION_NAMES.join(" → ")}`);
  }
}

function region(index) {
  const end = index + 1 < starts.length ? starts[index + 1] : lines.length;
  return lines.slice(starts[index], end).join("\n").replace(/\s+$/, "") + "\n";
}

const HEADER = (title, extra = "") =>
  [
    `/* ${title}`,
    " *",
    " * Verbatim from docs/prototype/echo-desktop-player.html (the visual source of",
    " * truth). Do not hand-edit declarations here: change the prototype and re-run",
    " * `node scripts/extract-prototype-css.mjs` so the app cannot drift from it.",
    extra ? ` * ${extra}` : null,
    " *",
    " * Declaration order is preserved. Imports follow the intended cascade:",
    " * tokens → shell → library → player → responsive → app-extras.",
    " */",
    "",
  ]
    .filter((l) => l !== null)
    .join("\n");



const files = {
  "tokens.css": HEADER(
    "Echo semantic design tokens and base reset.",
    "The two built-in themes share one light workspace and differ in artwork form.",
  ),
  "shell.css": HEADER(
    "Application frame: sidebar, workspace topbar, settings dialog, toast and",
    "confirmation dialog.",
  ),
  "library.css": HEADER(
    "Library workspace: view head, sort popover, track table, song menu and the",
    "playlist surfaces.",
  ),
  "player.css": HEADER(
    "Persistent player bar, immersive now-playing surface, queue popover and the",
    "lyrics column.",
  ),
  "responsive.css": HEADER("Responsive overrides (≤1100px / ≤760px)."),
};

// --- assemble regions -------------------------------------------------------
// Each comment anchor is included in its generated file. The final responsive
// region ends at the prototype's closing </style> tag.
const tokens = region(0);
const shell = region(1);
const library = region(2);
const player = region(3);
const responsive = region(4);

mkdirSync(OUT_DIR, { recursive: true });
const write = (name, body) => {
  writeFileSync(resolve(OUT_DIR, name), files[name] + body);
  return body.split("\n").length;
};

// --- notch player -----------------------------------------------------------
// The notch prototype holds product CSS plus a demo page; only the marked block
// ships. Missing markers are a hard error rather than an empty file, so a
// prototype edit cannot silently drop the window's stylesheet.
const NOTCH_HEADER = [
  "/* macOS notch player window",
  " *",
  " * Verbatim from docs/prototype/echo-macos-notch-player.html (the visual source",
  " * of truth) — only the block between its @notch-product markers. Do not",
  " * hand-edit declarations here: change the prototype and re-run",
  " * `node scripts/extract-prototype-css.mjs` so the app cannot drift from it.",
  " *",
  " * Application tokens (--bg / --accent / --focus-ring …) come from tokens.css;",
  " * this file only adds the window's own --notch-* variables and rules.",
  " */",
  "",
].join("\n");

function notchRegion() {
  const html = readFileSync(NOTCH_SRC, "utf8");
  const start = html.indexOf("/* ══ @notch-product:start");
  const end = html.indexOf("/* ══ @notch-product:end");
  if (start < 0 || end < 0 || end <= start) {
    throw new Error(
      "notch prototype is missing the @notch-product:start / @notch-product:end markers",
    );
  }
  // Drop the marker comments themselves; keep everything between them verbatim.
  const startLineEnd = html.indexOf("\n", html.indexOf("*/", start));
  return html.slice(startLineEnd + 1, end).replace(/\s+$/, "") + "\n";
}

const counts = {
  "tokens.css": write("tokens.css", tokens),
  "shell.css": write("shell.css", shell),
  "library.css": write("library.css", library),
  "player.css": write("player.css", player),
  "responsive.css": write("responsive.css", responsive),
};

const notchBody = notchRegion();
writeFileSync(resolve(OUT_DIR, "notch.css"), NOTCH_HEADER + notchBody);
counts["notch.css"] = notchBody.split("\n").length;

const total = Object.entries(counts)
  .map(([name, n]) => `${name} (${n} lines)`)
  .join(", ");
process.stdout.write(`extracted ${lines.length} prototype CSS lines → ${total}\n`);
