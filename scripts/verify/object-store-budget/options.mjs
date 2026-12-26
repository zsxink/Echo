import { join, resolve } from "node:path";
import { root } from "./constants.mjs";

export function fail(message) {
  throw new Error(message);
}

function parseInteger(name, value, { min = 0 } = {}) {
  if (!/^\d+$/.test(String(value))) {
    fail(`--${name} must be a non-negative integer, got ${value}`);
  }
  const parsed = Number(value);
  if (!Number.isSafeInteger(parsed) || parsed < min) {
    fail(`--${name} must be an integer >= ${min}, got ${value}`);
  }
  return parsed;
}

function parseNumber(name, value, { min = 0 } = {}) {
  const parsed = Number(value);
  if (!Number.isFinite(parsed) || parsed < min) {
    fail(`--${name} must be a number >= ${min}, got ${value}`);
  }
  return parsed;
}

export function parseOptions(argv) {
  const values = new Map();
  const flags = new Set();
  const flagNames = new Set(["keep-logs", "no-negative-checks", "skip-build"]);
  for (let index = 0; index < argv.length; index += 1) {
    const raw = argv[index];
    if (!raw.startsWith("--")) {
      fail(`unexpected argument: ${raw}`);
    }
    const body = raw.slice(2);
    const equals = body.indexOf("=");
    const name = equals >= 0 ? body.slice(0, equals) : body;
    if (flagNames.has(name)) {
      if (equals >= 0) fail(`--${name} does not take a value`);
      flags.add(name);
      continue;
    }
    let value;
    if (equals >= 0) {
      value = body.slice(equals + 1);
    } else {
      if (index + 1 >= argv.length || argv[index + 1].startsWith("--")) {
        fail(`--${name} requires a value`);
      }
      index += 1;
      value = argv[index];
    }
    values.set(name, value);
  }
  const allowed = new Set([
    "songs",
    "idle-minutes",
    "runs",
    "scenario",
    "commits",
    "page-kib",
    "profile",
    "batch-size",
    "overlap-songs",
    "overlap-batch-size",
    "audio-bytes",
    "out",
    "binary",
    "resume-from",
  ]);
  for (const name of values.keys()) {
    if (!allowed.has(name)) fail(`unknown option --${name}`);
  }

  const songs = parseInteger("songs", values.get("songs") ?? "50000", { min: 1 });
  const idleMinutes = parseNumber("idle-minutes", values.get("idle-minutes") ?? "30");
  const runs = parseInteger("runs", values.get("runs") ?? "3", { min: 1 });
  const profile = values.get("profile") ?? "release";
  if (profile !== "debug" && profile !== "release") {
    fail(`--profile must be debug or release, got ${profile}`);
  }
  const scenarioSelection = parseScenarioSelection(values.get("scenario") ?? "all");
  const audioBytes = parseInteger("audio-bytes", values.get("audio-bytes") ?? "2048", { min: 1 });
  const batchSize = parseInteger(
    "batch-size",
    values.get("batch-size") ?? String(Math.min(10000, songs)),
    { min: 1 },
  );
  const overlapSongs = parseInteger(
    "overlap-songs",
    values.get("overlap-songs") ?? String(Math.min(10000, songs)),
    { min: 1 },
  );
  const overlapBatchSize = parseInteger(
    "overlap-batch-size",
    values.get("overlap-batch-size") ?? String(overlapSongs),
    { min: 1 },
  );
  const commits =
    values.has("commits") ? parseInteger("commits", values.get("commits"), { min: 1 }) : null;
  const pageKib =
    values.has("page-kib") ? values.get("page-kib").split(",").map((part) =>
      parseInteger("page-kib", part, { min: 1 })) : null;
  const longLived = scenarioSelection.has("long-lived");
  if (longLived) {
    if (scenarioSelection.size !== 1 || !commits || !pageKib) {
      fail("long-lived must run alone with --commits and --page-kib");
    }
    if (new Set(pageKib).size !== pageKib.length ||
        pageKib.some((size) => ![32, 64, 128, 256].includes(size))) {
      fail("page-kib requires distinct targets from 32,64,128,256");
    }
  }
  const outValue = values.get("out");
  const sustainedOnly = scenarioSelection.size === 1 && scenarioSelection.has("sustained");
  const out = outValue
    ? resolve(process.cwd(), outValue)
    : join(
        root,
        "artifacts",
        longLived ? "object-store-long-lived.json" : sustainedOnly ? "object-store-sustained.json" : "object-store-budget.json",
      );
  const resumeFrom = values.has("resume-from") ? resolve(values.get("resume-from")) : null;
  if (resumeFrom && (!longLived || !values.get("resume-from") || resumeFrom === out)) {
    fail("--resume-from requires long-lived and a source report distinct from --out");
  }

  return {
    songs,
    idleMinutes,
    idleSeconds: Math.round(idleMinutes * 60),
    runs,
    scenarioSelection,
    commits,
    pageKib,
    profile,
    audioBytes,
    batchSize,
    overlapSongs,
    overlapBatchSize,
    out,
    resumeFrom,
    binary: values.get("binary") ? resolve(process.cwd(), values.get("binary")) : null,
    keepLogs: flags.has("keep-logs"),
    negativeChecks: !flags.has("no-negative-checks"),
    skipBuild: flags.has("skip-build"),
  };
}

function parseScenarioSelection(value) {
  const selected = new Set();
  for (const raw of value.split(",")) {
    const token = raw.trim();
    if (!token) continue;
    switch (token) {
      case "all":
        for (const item of ["initial", "overlap", "contention", "takeover", "idle"]) {
          selected.add(item);
        }
        break;
      case "initial":
      case "overlap":
      case "contention":
      case "takeover":
      case "idle":
        selected.add(token);
        break;
      case "sustained":
        selected.add(token);
        break;
      case "long-lived":
        selected.add(token);
        break;
      default:
        fail(`unknown --scenario ${token}`);
    }
  }
  if (selected.size === 0) fail("--scenario selected no scenarios");
  return selected;
}
