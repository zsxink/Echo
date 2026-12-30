#!/usr/bin/env node
// Task 7.3: the active rustc must match rust-toolchain.toml exactly, and every
// CI workflow must pin the very same channel.
//
// `rust-toolchain.toml` is the single source of the pinned toolchain. The
// `dtolnay/rust-toolchain` action cannot read a toolchain file (its `toolchain`
// input is required), so the workflows repeat the version literally — this
// gate is what keeps those copies honest: a pin that drifts from the file
// fails here instead of quietly building with another toolchain.

import { readdirSync, readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(fileURLToPath(new URL(".", import.meta.url)), "..", "..");
const toolchain = readFileSync(resolve(ROOT, "rust-toolchain.toml"), "utf8").match(/^channel\s*=\s*"([^"]+)"/m)?.[1];
const rustc = spawnSync("rustc", ["--version"], { cwd: ROOT, encoding: "utf8" });
const active = rustc.stdout.trim().match(/^rustc\s+([^\s]+)/)?.[1];
if (!toolchain || rustc.status !== 0 || !active || active !== toolchain) {
  process.stderr.write(`FAIL toolchain: rust-toolchain.toml=${toolchain || "missing"}, rustc=${active || rustc.stderr.trim() || "unavailable"}\n`);
  process.exit(1);
}

const workflowsDir = resolve(ROOT, ".github", "workflows");
const drifted = [];
for (const name of readdirSync(workflowsDir).filter((entry) => entry.endsWith(".yml"))) {
  const text = readFileSync(resolve(workflowsDir, name), "utf8");
  const lines = text.split("\n");
  for (let index = 0; index < lines.length; index += 1) {
    if (!lines[index].includes("uses: dtolnay/rust-toolchain@")) continue;
    // The pin lives in the `with:` block of the step that follows.
    for (let scan = index + 1; scan < lines.length && lines[scan].trim() !== ""; scan += 1) {
      const match = lines[scan].match(/^\s*toolchain:\s*"?([^"\s]+)"?\s*$/);
      if (match) {
        if (match[1] !== toolchain) {
          drifted.push(`${name}:${scan + 1} pins ${match[1]}`);
        }
        break;
      }
    }
  }
}
if (drifted.length > 0) {
  process.stderr.write(
    `FAIL toolchain: workflow pin(s) ${drifted.join(", ")} do not match rust-toolchain.toml=${toolchain}\n`,
  );
  process.exit(1);
}

process.stdout.write(`ok toolchain: rustc ${active} matches rust-toolchain.toml; every workflow pins ${toolchain}\n`);
