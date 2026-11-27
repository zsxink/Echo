#!/usr/bin/env node
// Task 5.1: source-file and public-trait scale gate.
//
// The ratchet has two files, one purpose each:
//   - scripts/verify/scale-baseline.json — the frozen maximum set. It records
//     which oversized files / wide traits existed when the limit was adopted.
//     Editing it to add an entry is exactly what this gate exists to prevent.
//   - scripts/verify/scale-allowlist.json — the *active* exception list. It may
//     shrink as files are split, but every entry must still be in the baseline.
// Pull-request CI also compares both lists with the target commit, so an
// edit to the ceiling cannot authorize a new exception in the same patch.

import { spawnSync } from "node:child_process";
import { readFileSync, readdirSync } from "node:fs";
import { join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const DEFAULT_ROOT = resolve(fileURLToPath(new URL(".", import.meta.url)), "..", "..");
const ROOT = resolve(process.env.ECHO_SCALE_ROOT || DEFAULT_ROOT);
const ALLOWLIST_PATH = resolve(DEFAULT_ROOT, "scripts", "verify", "scale-allowlist.json");
const BASELINE_PATH = resolve(DEFAULT_ROOT, "scripts", "verify", "scale-baseline.json");

const SOURCE_EXTENSIONS = new Set([".css", ".js", ".jsx", ".mjs", ".rs", ".ts", ".tsx"]);
const IGNORED_PARTS = new Set([".git", "node_modules", "target", "dist", "build"]);
const errors = [];

function walk(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.isDirectory() && IGNORED_PARTS.has(entry.name)) continue;
    const path = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walk(path));
    else out.push(path);
  }
  return out;
}

function addedEntries(current, ceiling) {
  return ["files", "traits"].flatMap((key) =>
    current[key].filter((entry) => !ceiling[key].includes(entry)),
  ).sort();
}

function verifyShrinkOnly(baseRef, path, current) {
  const name = relative(DEFAULT_ROOT, path).replaceAll("\\", "/");
  const result = spawnSync("git", ["show", `${baseRef}:${name}`], {
    cwd: DEFAULT_ROOT,
    encoding: "utf8",
  });
  if (result.status !== 0) {
    errors.push(`could not read ${name} at the target commit ${baseRef}`);
    return;
  }
  const previous = JSON.parse(result.stdout);
  const additions = addedEntries(current, previous);
  if (additions.length) {
    errors.push(`${name} grew relative to target commit: ${additions.join(", ")}`);
  }
}

const allowlist = JSON.parse(readFileSync(ALLOWLIST_PATH, "utf8"));
const baseline = JSON.parse(readFileSync(BASELINE_PATH, "utf8"));
const listsAreWellFormed =
  Array.isArray(allowlist.files) &&
  Array.isArray(allowlist.traits) &&
  Array.isArray(baseline.files) &&
  Array.isArray(baseline.traits);
if (!listsAreWellFormed) {
  errors.push("scale allowlist/baseline must each carry `files` and `traits` arrays");
} else {
  // The allowlist may only shrink relative to the frozen baseline: every entry
  // it keeps must have been recorded in the baseline. Running the comparison
  // this direction (subset, not equality) is what makes "shrink-only" mean
  // something — an allowlist entry with no baseline counterpart is an expansion.
  const outsideBaseline = addedEntries(allowlist, baseline);
  if (outsideBaseline.length) {
    errors.push(
      "scale allowlist was expanded or changed; only removing baseline entries is allowed" +
        ` (not in scale-baseline.json: ${outsideBaseline.join(", ")})`,
    );
  }
  let baseRef = process.env.ECHO_SCALE_BASE_SHA;
  if (process.env.GITHUB_EVENT_NAME === "pull_request") {
    const parent = spawnSync("git", ["rev-parse", "--verify", "HEAD^1"], {
      cwd: DEFAULT_ROOT,
      encoding: "utf8",
    });
    baseRef = parent.status === 0 ? parent.stdout.trim() : undefined;
    if (!baseRef) errors.push("could not resolve the pull request merge commit's target parent");
  }
  if (baseRef) {
    if (!/^[a-f0-9]{40}$/.test(baseRef)) {
      errors.push("ECHO_SCALE_BASE_SHA must be a full Git commit SHA");
    } else {
      verifyShrinkOnly(baseRef, BASELINE_PATH, baseline);
      verifyShrinkOnly(baseRef, ALLOWLIST_PATH, allowlist);
    }
  }
}
const allowedFiles = new Set(allowlist.files || []);
const allowedTraits = new Set(allowlist.traits || []);

for (const path of walk(ROOT)) {
  // Normalize to forward slashes so the allowlist keys match on every platform
  // (on Windows `relative()` yields backslashes and no allowlisted file or
  // trait ever matched, red-ing machines CI keeps green).
  const rel = relative(ROOT, path).replaceAll("\\", "/");
  const ext = rel.slice(rel.lastIndexOf("."));
  if (!SOURCE_EXTENSIONS.has(ext) || /(^|\/)(generated|gen)(\/|\.)|\.generated\./.test(rel)) continue;
  const source = readFileSync(path, "utf8");
  const lines = source.split("\n").length;
  if (lines > 1000 && !allowedFiles.has(rel)) errors.push(`${rel}: ${lines} lines exceeds 1000`);

  if (ext !== ".rs") continue;
  for (const match of source.matchAll(/pub\s+trait\s+([A-Za-z_][A-Za-z0-9_]*)[^{]*\{/g)) {
    const start = match.index + match[0].length;
    let depth = 1;
    let end = start;
    for (; end < source.length && depth; end += 1) {
      if (source[end] === "{") depth += 1;
      if (source[end] === "}") depth -= 1;
    }
    const body = source.slice(start, end - 1);
    const methods = [...body.matchAll(/\bfn\s+[A-Za-z_][A-Za-z0-9_]*\s*\(/g)].length;
    const key = `${rel}::${match[1]}`;
    if (methods > 6 && !allowedTraits.has(key)) errors.push(`${key}: ${methods} methods exceeds 6`);
  }
}

if (errors.length) {
  process.stderr.write(`FAIL scale gate:\n${errors.map((e) => `- ${e}`).join("\n")}\n`);
  process.exit(1);
}
process.stdout.write("ok scale gate: source-file and public-trait limits hold; allowlist did not grow\n");
