import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { getLibraryCountsSnapshot, resetLibraryCounts, useLibraryCountSync } from "./libraryCounts";

const counts = (all: number) => ({ all, favorites: 0, recent: 0, artists: 1, albums: 1 });
const echo = (
  globalThis as unknown as { __echoTest: { setInvoke(command: string, value: unknown): void } }
).__echoTest;

describe("library count root isolation", () => {
  it("ignores an old root count response after the root changes", async () => {
    resetLibraryCounts();
    let resolveOld!: (value: unknown) => void;
    echo.setInvoke("library_counts", () => new Promise((resolve) => (resolveOld = resolve)));
    const { rerender } = renderHook(({ root }) => useLibraryCountSync(true, root), {
      initialProps: { root: "root-old" },
    });
    echo.setInvoke("library_counts", counts(2));
    rerender({ root: "root-new" });
    await act(async () => {
      await Promise.resolve();
    });
    expect(getLibraryCountsSnapshot().all).toBe(2);

    await act(async () => resolveOld(counts(99)));
    expect(getLibraryCountsSnapshot().all).toBe(2);
    resetLibraryCounts();
  });
});
