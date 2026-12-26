import { useState } from "react";

/** Copy a non-secret identifier or digest; never reads or stores credential values. */
export function ObjectStoreCopyButton({
  text,
  label = "复制摘要",
}: {
  readonly text: string;
  readonly label?: string;
}) {
  const [state, setState] = useState<"idle" | "copied" | "failed">("idle");

  async function copy() {
    try {
      if (typeof navigator === "undefined" || !navigator.clipboard) {
        throw new Error("clipboard unavailable");
      }
      await navigator.clipboard.writeText(text);
      setState("copied");
    } catch {
      setState("failed");
    }
  }

  return (
    <button
      type="button"
      className="btn"
      onClick={() => void copy()}
      aria-label={label}
      data-testid="object-store-copy"
    >
      {state === "copied" ? "已复制" : state === "failed" ? "复制失败" : label}
    </button>
  );
}
