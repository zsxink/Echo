#!/usr/bin/env node
// Task 12.4: static WCAG and motion checks for the two built-in theme prototypes.
//
// Verifies the shared echo-vinyl / echo-square workspace tokens, light/dark
// immersive fallback palettes, lyric distance hierarchy, focus indicators and
// reduced-motion rules. Normal text requires 4.5:1; large text and key icons
// require 3:1. The playing vinyl keeps its 12-second spin under reduced motion.

import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(fileURLToPath(new URL(".", import.meta.url)), "..", "..", "..");
const APP = resolve(ROOT, "apps", "desktop");
const STYLES = resolve(APP, "src", "styles");
const readStyle = (name) => readFileSync(resolve(STYLES, name), "utf8");
const tokensCss = readStyle("tokens.css");
const playerCss = readStyle("player.css");
const responsiveCss = readStyle("responsive.css");
const prototype = readFileSync(resolve(ROOT, "docs", "prototype", "echo-desktop-player.html"), "utf8");
const staticOnly = process.argv.includes("--static-only");

function fail(message) {
  process.stderr.write(`FAIL 12.4: ${message}\n`);
  process.exit(1);
}

function pass(message) {
  process.stdout.write(`  ok: ${message}\n`);
}

function parseBlock(css, selector) {
  const start = css.indexOf(selector);
  if (start < 0) fail(`token block '${selector}' not found`);
  const open = css.indexOf("{", start);
  if (open < 0) fail(`no block for '${selector}'`);
  let depth = 1;
  let index = open + 1;
  while (depth > 0 && index < css.length) {
    if (css[index] === "{") depth += 1;
    if (css[index] === "}") depth -= 1;
    index += 1;
  }
  if (depth !== 0) fail(`unclosed block for '${selector}'`);
  return css.slice(open + 1, index - 1);
}

function tokenValues(block) {
  const values = {};
  const pattern = /--([a-z0-9-]+)\s*:\s*([^;]+);/g;
  let match;
  while ((match = pattern.exec(block))) values[match[1]] = match[2].trim();
  return values;
}

const base = tokenValues(parseBlock(tokensCss, ":root {"));
const immersiveStyles = {
  light: tokenValues(parseBlock(tokensCss, "body.player-mode-light {")),
  dark: tokenValues(parseBlock(tokensCss, "body.player-mode-dark {")),
};

function token(name, style) {
  const overrides = style ? immersiveStyles[style] : null;
  let value = overrides?.[name] || base[name];
  let guard = 0;
  while (value?.startsWith("var(") && guard < 12) {
    const inner = /^var\(--([a-z0-9-]+)(?:\s*,[^)]+)?\)$/.exec(value);
    if (!inner) break;
    value = overrides?.[inner[1]] || base[inner[1]] || value;
    guard += 1;
  }
  return value;
}

function oklabToLinearRgb(L, a, b) {
  const l_ = L + 0.3963377774 * a + 0.2158037573 * b;
  const m_ = L - 0.1055613458 * a - 0.0638541728 * b;
  const s_ = L - 0.0894841775 * a - 1.291485548 * b;
  const l = l_ ** 3;
  const m = m_ ** 3;
  const s = s_ ** 3;
  return [
    l * 4.0767416621 - m * 3.3077115913 + s * 0.2309699292,
    l * -1.2684380046 + m * 2.6097574011 + s * -0.3413193965,
    l * -0.0041960863 - m * 0.7034186147 + s * 1.707614701,
  ];
}

function fromHex(hex) {
  const value = hex.slice(1);
  const expanded = value.length === 3 ? [...value].map((char) => char + char).join("") : value;
  if (expanded.length !== 6 || !/^[\da-f]{6}$/i.test(expanded)) {
    throw new Error(`cannot parse hex color: ${hex}`);
  }
  return [0, 2, 4].map((index) => parseInt(expanded.slice(index, index + 2), 16) / 255);
}

function toLinear(channel) {
  return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
}

function luminance(color) {
  let rgb;
  if (color.startsWith("oklch")) {
    const match = color.match(/oklch\(\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)\s*\)/);
    if (!match) throw new Error(`cannot parse oklch: ${color}`);
    const lightness = parseFloat(match[1]);
    const chroma = parseFloat(match[2]);
    const hue = parseFloat(match[3]) * (Math.PI / 180);
    rgb = oklabToLinearRgb(lightness, chroma * Math.cos(hue), chroma * Math.sin(hue));
  } else if (color.startsWith("#")) {
    rgb = fromHex(color).map(toLinear);
  } else {
    throw new Error(`cannot compute luminance for non-color value: ${color}`);
  }
  return 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
}

function contrast(one, two) {
  const first = luminance(one);
  const second = luminance(two);
  const [high, low] = first >= second ? [first, second] : [second, first];
  return (high + 0.05) / (low + 0.05);
}

function checkPair(label, foreground, background, threshold, style) {
  const fg = token(foreground, style);
  const bg = token(background, style);
  if (!fg || !bg) fail(`${label}: --${foreground} or --${background} is unresolved`);
  const ratio = contrast(fg, bg);
  if (ratio < threshold) fail(`${label}: ${ratio.toFixed(2)}:1 < ${threshold}:1`);
  pass(`${label}: ${ratio.toFixed(2)}:1 ≥ ${threshold}:1`);
}

// --- 1. Both built-in themes share verified workspace values, not runtime branches.
const themeMeta = prototype.match(/const THEME_META = \{([\s\S]*?)\n\};/);
if (!themeMeta) fail("THEME_META is missing from the product prototype");
const themeIds = [...themeMeta[1].matchAll(/^\s*"(echo-[a-z-]+)":\s*\{\s*name:/gm)].map((match) => match[1]);
if (JSON.stringify(themeIds) !== JSON.stringify(["echo-vinyl", "echo-square"])) {
  fail(`expected exactly echo-vinyl and echo-square, found ${themeIds.join(", ") || "none"}`);
}
if (!/data-echo-theme="echo-vinyl" data-color-scheme="light"/.test(prototype)) {
  fail("prototype default is not echo-vinyl with a light workspace");
}
if (!/"echo-vinyl":\s*\{\s*name:\s*"黑胶沉浸",\s*kind:\s*"vinyl"/.test(themeMeta[1])) {
  fail("echo-vinyl does not declare vinyl artwork");
}
if (!/"echo-square":\s*\{\s*name:\s*"方寸律动",\s*kind:\s*"square"/.test(themeMeta[1])) {
  fail("echo-square does not declare square artwork");
}
if (!/\.playing-cover\s*\{/.test(playerCss) || !/\.square-cover\s*\{/.test(playerCss)) {
  fail("vinyl or square prototype artwork styles are missing");
}
if (/\[data-echo-theme\s*=\s*["']?echo-(?:vinyl|square)/.test(`${tokensCss}\n${playerCss}`)) {
  fail("theme-id-specific CSS branches are not allowed; use semantic tokens and artwork kind");
}
pass("prototype declares exactly echo-vinyl and echo-square with shared semantic workspace tokens");

const TEXT_PAIRS = [
  ["body text on workspace", "fg", "bg", 4.5],
  ["secondary text on workspace", "fg-2", "bg", 4.5],
  ["muted text on workspace", "muted", "bg", 4.5],
  ["body text on surface", "fg", "surface", 4.5],
  ["secondary text on surface", "fg-2", "surface", 4.5],
  ["muted text on surface", "muted", "surface", 4.5],
  ["body text on warm surface", "fg", "surface-warm", 4.5],
  ["secondary text on warm surface", "fg-2", "surface-warm", 4.5],
  ["muted text on warm surface", "muted", "surface-warm", 4.5],
  ["button label on strong accent", "on-accent", "accent-strong", 4.5],
];
const UI_PAIRS = [
  ["large label/icon on accent", "on-accent", "accent", 3],
  ["accent icon on workspace", "accent", "bg", 3],
  ["strong accent icon on workspace", "accent-strong", "bg", 3],
  ["favorite icon on workspace", "danger", "bg", 3],
  ["success icon on surface", "success", "surface", 3],
  ["warning icon on surface", "warn", "surface", 3],
  ["SQ badge on surface", "quality-sq", "surface", 3],
  ["HQ badge on surface", "quality-hq", "surface", 3],
];

for (const theme of themeIds) {
  for (const [name, fg, bg, threshold] of TEXT_PAIRS) checkPair(`${theme}: ${name}`, fg, bg, threshold);
  for (const [name, fg, bg, threshold] of UI_PAIRS) checkPair(`${theme}: ${name}`, fg, bg, threshold);
}

// --- 2. Immersive foregrounds, lyric hierarchy and focus indicators.
for (const style of ["light", "dark"]) {
  for (const [name, fg, bg, threshold] of [
    ["immersive body text", "player-on", "player-background", 4.5],
    ["current lyric", "lyric-current-color", "player-background", 4.5],
    ["lyric fill", "lyric-fill-color", "player-background", 4.5],
    ["immersive strong accent icon", "accent-strong", "player-background", 3],
    ["slider thumb icon", "accent", "player-background", 3],
  ]) {
    checkPair(`${style}: ${name}`, fg, bg, threshold, style);
  }
}

const expectedAlphas = {
  light: ["68%", "56%", "46%", "38%"],
  dark: ["58%", "46%", "36%", "28%"],
};
for (const [style, expected] of Object.entries(expectedAlphas)) {
  const actual = [1, 2, 3, 4].map((index) => token(`lyric-alpha-${index}`, style));
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    fail(`${style}: lyric distance alphas ${actual.join("/")} != ${expected.join("/")}`);
  }
  const mask = token("lyric-edge-mask", style);
  const stops = style === "light" ? ["16%", "82%"] : ["14%", "84%"];
  if (!stops.every((stop) => mask.includes(stop))) fail(`${style}: lyric edge mask stops are not ${stops.join("/")}`);
  pass(`${style}: lyric distances ${expected.join("/")} and edge mask ${stops.join("/")}`);
}
for (const distance of [1, 2, 3, 4]) {
  if (!new RegExp(`\\.lyric-line\\[data-lyric-distance="${distance}"\\]\\s*\\{[^}]*--lyric-line-alpha:\\s*var\\(--lyric-alpha-${distance}\\)`, "s").test(playerCss)) {
    fail(`lyric distance ${distance} is not mapped to --lyric-alpha-${distance}`);
  }
}
if (!/\.lyric-line\.is-current\s*\{[^}]*color:\s*var\(--lyric-current-color\)/s.test(playerCss)) {
  fail("current lyric does not use its full foreground token");
}
if (!/\.lyric-line:not\(\.is-current\):hover,\s*\.lyric-line:not\(\.is-current\):focus-visible\s*\{\s*color:\s*var\(--lyric-current-color\)/.test(playerCss)) {
  fail("non-current lyric hover/focus does not restore full foreground");
}
if (!/\.lyric-line\.is-current \.lyric-char\s*\{[\s\S]*?var\(--lyric-fill\)[\s\S]*?240ms linear/.test(playerCss)) {
  fail("estimated character fill does not use --lyric-fill with a 240ms linear transition");
}
pass("current lyrics, hover/focus and character fill use full semantic foregrounds");

if (!/button:focus-visible,[\s\S]*?box-shadow:\s*var\(--focus-ring\)/.test(tokensCss)) {
  fail("shared control focus-visible rule is missing");
}
if (!/3\.5px color-mix\(in oklab, var\(--accent\) 18%, transparent\)/.test(base["focus-ring"] || "")) {
  fail("focus ring no longer uses the 3.5px accent indicator");
}
if (!/\.track-table tbody tr\.track-row:focus-visible\s*\{[^}]*var\(--accent\) 55%/s.test(readStyle("library.css"))) {
  fail("track-row keyboard focus indicator is missing");
}
if (!/#btn-toggle-lyrics-focus:focus-visible,\s*#btn-collapse-immersive:focus-visible\s*\{[^}]*outline:\s*2px solid currentColor/s.test(playerCss)) {
  fail("immersive action buttons lack a solid currentColor focus outline");
}
pass("focus-visible rules cover controls, track rows and immersive actions; solid outline colors meet 3:1 above");

// --- 3. Reduced motion clamps the cascade and preserves only active vinyl spin.
const universalMotion = [...responsiveCss.matchAll(/@media \(prefers-reduced-motion: reduce\) \{([^}]*)\}/g)]
  .map((match) => match[1])
  .filter((body) => body.includes("*::before"))
  .join("\n");
if (!universalMotion) fail("no universal reduced-motion block with *, *::before, *::after");
for (const [property, value] of [
  ["animation-duration", "1ms"],
  ["animation-iteration-count", "1"],
  ["transition-duration", "1ms"],
  ["scroll-behavior", "auto"],
]) {
  if (!new RegExp(`${property}:\\s*${value}(?:\\s*!important)?`).test(universalMotion)) {
    fail(`reduced-motion does not clamp ${property} to ${value}`);
  }
}
pass("reduced motion clamps animation, transitions and scrolling for every element");

if (!/@keyframes record-spin/.test(playerCss)) fail("@keyframes record-spin is missing");
if (!/\.playing-cover\.is-playing \.vinyl-ring\s*\{\s*animation:\s*record-spin 12s linear infinite;\s*\}/.test(playerCss)) {
  fail("base vinyl spin is not scoped to the playing state");
}
const spinException = /\.playing-cover\.is-playing \.vinyl-ring\s*\{\s*animation:\s*record-spin 12s linear infinite !important;\s*\}/;
if (!spinException.test(responsiveCss)) fail("reduced-motion vinyl spin exception is missing");
if (responsiveCss.indexOf(".playing-cover.is-playing .vinyl-ring") < responsiveCss.indexOf("@media (prefers-reduced-motion: reduce)")) {
  fail("vinyl spin exception does not follow the universal reduced-motion clamp");
}
if (!/\.square-cover\s*\{\s*transition:\s*none !important;\s*\}/.test(responsiveCss)) {
  fail("square artwork does not switch scale immediately under reduced motion");
}
pass("12-second infinite vinyl spin is restored only for .is-playing; square scale has no reduced-motion transition");

// --- 4. Dynamic accessibility suites run outside --static-only.
function run(command, args, cwd) {
  const result = spawnSync(command, args, { cwd, encoding: "utf8" });
  if (result.status !== 0) {
    process.stderr.write(`FAIL 12.4: '${command} ${args.join(" ")}' exited ${result.status}\n${result.stderr || result.stdout}\n`);
    process.exit(1);
  }
}

if (!staticOnly) {
  run("pnpm", ["--filter", "@echo/desktop", "typecheck"], APP);
  run("pnpm", [
    "--filter", "@echo/desktop", "test", "--", "--run",
    "src/app/accessibility.test.tsx",
    "src/features/player/ImmersivePlayer.test.tsx",
    "src/features/player/PlayerBar.test.tsx",
  ], APP);
} else {
  process.stdout.write("  skip: typecheck + a11y suites (covered by the Frontend job)\n");
}

process.stdout.write(
  `ok 12.4: two built-in theme prototypes pass WCAG text/icon contrast, lyric hierarchy, focus and reduced-motion checks${staticOnly ? " (static-only)" : ""}\n`,
);
