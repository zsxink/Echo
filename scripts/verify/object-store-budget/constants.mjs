import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

export const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..");
export const testArgs = ["--ignored", "--nocapture", "--test-threads=1", "budget_entry"];
export const serverBackend =
  "loopback counting stand-in (memory head/claims, temp-file objects/pages; not RustFS)";
export const wakeupsUnavailable = "unavailable (getrusage reports context switches only)";
