import { spawn, spawnSync } from "node:child_process";
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";
import { root, testArgs } from "./constants.mjs";
import { fail } from "./options.mjs";

export function buildTestBinary(options, name = "object_store_budget", crate = "echo-desktop") {
  if (options.binary) {
    if (!existsSync(options.binary)) fail(`--binary not found: ${options.binary}`);
    return options.binary;
  }
  if (options.skipBuild) fail("--skip-build requires --binary");
  console.log(`building ${name} (${options.profile})...`);
  const args = [
    "test",
    "-p",
    crate,
    "--test",
    name,
    "--no-run",
    "--message-format=json",
  ];
  if (options.profile === "release") args.push("--release");
  const result = spawnSync("cargo", args, {
    cwd: root,
    env: process.env,
    encoding: "utf8",
    timeout: 30 * 60 * 1000,
    maxBuffer: 512 * 1024 * 1024,
  });
  if (result.error) fail(`cargo build failed: ${result.error.message}`);
  if (result.status !== 0) {
    const stderr = (result.stderr ?? "").trim();
    const stdoutTail = (result.stdout ?? "").trim().split("\n").slice(-10).join("\n");
    fail(`cargo build failed (status ${result.status})\n${stderr}\n${stdoutTail}`);
  }
  let executable = null;
  for (const line of (result.stdout ?? "").split("\n")) {
    if (!line.startsWith("{")) continue;
    let message;
    try {
      message = JSON.parse(line);
    } catch {
      continue;
    }
    if (
      message.reason === "compiler-artifact" &&
      message.target?.name === name &&
      typeof message.executable === "string"
    ) {
      executable = message.executable;
    }
  }
  if (!executable) fail(`cargo did not report a ${name} test binary`);
  console.log(`built ${relative(root, executable)}`);
  return executable;
}

function sleep(ms) {
  return new Promise((resolveSleep) => setTimeout(resolveSleep, ms));
}

function startRole(binary, env) {
  const child = spawn(binary, testArgs, {
    cwd: root,
    env: { ...process.env, ...env },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stdout = "";
  let stderr = "";
  let result = null;
  child.stdout.setEncoding("utf8");
  child.stderr.setEncoding("utf8");
  child.stdout.on("data", (chunk) => {
    stdout += chunk;
  });
  child.stderr.on("data", (chunk) => {
    stderr += chunk;
  });
  const done = new Promise((resolveDone) => {
    child.on("error", (error) => {
      result = { code: null, signal: null, error: error.message, stdout, stderr };
      resolveDone(result);
    });
    child.on("close", (code, signal) => {
      result = { code, signal, error: null, stdout, stderr };
      resolveDone(result);
    });
  });
  return {
    child,
    done,
    get result() {
      return result;
    },
  };
}

async function waitForPort(portFile, server, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (server.result) {
      fail(
        `server exited before writing a port (code ${server.result.code}, signal ${server.result.signal})` +
          `\n${server.result.stderr.slice(-2000)}`,
      );
    }
    if (existsSync(portFile)) {
      const text = readFileSync(portFile, "utf8").trim();
      if (/^\d+$/.test(text)) {
        const port = Number(text);
        if (port > 0 && port < 65536) return port;
      }
    }
    await sleep(20);
  }
  fail(`server did not publish a port within ${timeoutMs} ms`);
}

async function waitWithTimeout(promise, timeoutMs) {
  const result = await Promise.race([
    promise.then((value) => ({ value })),
    sleep(timeoutMs).then(() => ({ timeout: true })),
  ]);
  return result.timeout ? null : result.value;
}

function readJsonIfPresent(path) {
  if (!existsSync(path)) return { value: null, error: `missing ${relative(root, path)}` };
  try {
    return { value: JSON.parse(readFileSync(path, "utf8")), error: null };
  } catch (error) {
    return { value: null, error: `invalid JSON in ${relative(root, path)}: ${error.message}` };
  }
}

export function logTail(result, limit = 3000) {
  const combined = `${result?.stdout ?? ""}\n${result?.stderr ?? ""}`.trim();
  return combined.length > limit ? combined.slice(-limit) : combined;
}

export async function launchPair(binary, spec, runDir) {
  const prefix = join(runDir, spec.label);
  const portFile = `${prefix}.port`;
  const serverOut = `${prefix}.server.json`;
  const clientOut = `${prefix}.client.json`;
  for (const path of [portFile, serverOut, clientOut]) {
    rmSync(path, { force: true });
  }
  const baseEnv = {
    ECHO_BUDGET_SONGS: String(spec.songs ?? 50000),
    ECHO_BUDGET_AUDIO_BYTES: String(spec.audioBytes ?? 2048),
    ECHO_BUDGET_BATCH_SIZE: String(spec.batchSize ?? 10000),
    ECHO_BUDGET_OVERLAP_SONGS: String(spec.overlapSongs ?? 10000),
    ECHO_BUDGET_OVERLAP_BATCH_SIZE: String(spec.overlapBatchSize ?? 10000),
    ECHO_BUDGET_IDLE_MODE: spec.idleMode ?? "enabled",
    ECHO_BUDGET_IDLE_SECONDS: String(spec.idleSeconds ?? 0),
    ECHO_BUDGET_INJECT: spec.inject ?? "none",
  };
  const server = startRole(binary, {
    ...baseEnv,
    ECHO_BUDGET_ROLE: "server",
    ECHO_BUDGET_PORT_FILE: portFile,
    ECHO_BUDGET_SERVER_OUT: serverOut,
  });
  let port;
  try {
    port = await waitForPort(portFile, server, 60_000);
  } catch (error) {
    if (!server.result) {
      server.child.kill("SIGKILL");
      await server.done;
    }
    throw error;
  }
  const client = startRole(binary, {
    ...baseEnv,
    ECHO_BUDGET_ROLE: "client",
    ECHO_BUDGET_SCENARIO: spec.scenario,
    ECHO_BUDGET_PORT_FILE: portFile,
    ECHO_BUDGET_CLIENT_OUT: clientOut,
    ECHO_BUDGET_RUN_INDEX: String(spec.runIndex ?? 0),
  });
  const clientResult = await client.done;
  let serverResult = await waitWithTimeout(
    server.done,
    clientResult.code === 0 ? 60_000 : 5_000,
  );
  let serverTimedOut = false;
  if (!serverResult) {
    serverTimedOut = true;
    server.child.kill("SIGKILL");
    serverResult = await server.done;
  }
  const clientReport = readJsonIfPresent(clientOut);
  const serverReport = readJsonIfPresent(serverOut);
  const logBase = join(runDir, spec.label);
  writeFileSync(`${logBase}.client.log`, `${clientResult.stdout}\n${clientResult.stderr}`);
  writeFileSync(`${logBase}.server.log`, `${serverResult.stdout}\n${serverResult.stderr}`);
  return {
    spec,
    port,
    client: clientResult,
    server: serverResult,
    serverTimedOut,
    clientReport,
    serverReport,
    logs: {
      client: relative(root, `${logBase}.client.log`),
      server: relative(root, `${logBase}.server.log`),
    },
  };
}
