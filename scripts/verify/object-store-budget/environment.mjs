import { spawnSync } from "node:child_process";
import { cpus, platform, release, totalmem } from "node:os";

function systemValue(command) {
  const result = spawnSync(command[0], command.slice(1), { encoding: "utf8", timeout: 10_000 });
  return result.status === 0 ? result.stdout.trim() : null;
}

export function environmentInfo(options) {
  const memoryBytes = systemValue(["sysctl", "-n", "hw.memsize"]) ?? String(totalmem());
  const cpuCount = systemValue(["sysctl", "-n", "hw.ncpu"]) ?? String(cpus().length);
  const cpu = systemValue(["sysctl", "-n", "machdep.cpu.brand_string"]) ?? cpus()[0]?.model ?? null;
  return {
    platform: platform(),
    release: release(),
    arch: process.arch,
    node: process.version,
    os_version: systemValue(["sw_vers", "-productVersion"]),
    kernel: systemValue(["uname", "-r"]),
    cpu,
    cpu_count: Number(cpuCount),
    memory_bytes: Number(memoryBytes),
    cargo: systemValue(["cargo", "--version"]),
    rustc: systemValue(["rustc", "--version"]),
    git_head: systemValue(["git", "rev-parse", "HEAD"]),
    git_branch: systemValue(["git", "branch", "--show-current"]),
    git_dirty: systemValue(["git", "status", "--porcelain"]) !== "",
    generated_at: new Date().toISOString(),
    profile: options.profile,
  };
}
