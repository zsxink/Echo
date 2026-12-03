/**
 * Cross-window invalidation bridge.
 *
 * Each window owns its own JavaScript context, so a catalog mutation made from
 * the notch player (favorite) is invisible to the main window's React state
 * until the shell broadcasts it. These cases pin that bridge.
 */

import { afterEach, describe, expect, it, vi } from "vitest";

import {
  setLibraryRootId,
  setSyncBatchCoverRefresh,
  startLibraryEvents,
  subscribeLibraryInvalidations,
} from "./libraryInvalidation";

const echoTest = (
  globalThis as unknown as { __echoTest: { emit(event: string, payload: unknown): void } }
).__echoTest;

afterEach(() => {
  vi.useRealTimers();
  setLibraryRootId(null);
  vi.restoreAllMocks();
});

describe("library invalidation bridge", () => {
  it("re-reads when the shell reports a catalog mutation from another window", async () => {
    const listener = vi.fn();
    const stop = subscribeLibraryInvalidations(listener);
    const dispose = startLibraryEvents();
    // `listen` is async; give the subscription a macrotask to register.
    await new Promise((resolve) => setTimeout(resolve, 0));

    echoTest.emit("library://invalidated", { reason: "favorite" });

    expect(listener).toHaveBeenCalled();
    dispose();
    stop();
  });

  it("stops listening once disposed", async () => {
    const listener = vi.fn();
    const stop = subscribeLibraryInvalidations(listener);
    const dispose = startLibraryEvents();
    await new Promise((resolve) => setTimeout(resolve, 0));
    dispose();

    echoTest.emit("library://invalidated", { reason: "favorite" });

    expect(listener).not.toHaveBeenCalled();
    stop();
  });

  it("coalesces sync batches with a trailing refresh that keeps the final dirty data", async () => {
    vi.useFakeTimers();
    setLibraryRootId("root-a");
    const listener = vi.fn();
    const stop = subscribeLibraryInvalidations(listener);
    const dispose = startLibraryEvents();
    await vi.advanceTimersByTimeAsync(0);

    echoTest.emit("library://invalidated", batch("batch-1", "root-a"));
    await vi.advanceTimersByTimeAsync(150);
    echoTest.emit("library://invalidated", batch("batch-2", "root-a"));
    await vi.advanceTimersByTimeAsync(199);
    expect(listener).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(listener).toHaveBeenCalledTimes(1);
    // A notification arriving while consumers process the flush is dirty again
    // and must produce a final refresh, rather than being swallowed.
    listener.mockImplementationOnce(() => {
      echoTest.emit("library://invalidated", batch("batch-4", "root-a"));
    });
    echoTest.emit("library://invalidated", batch("batch-4", "root-a"));
    await vi.advanceTimersByTimeAsync(199);
    expect(listener).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(listener).toHaveBeenCalledTimes(2);
    dispose();
    stop();
  });

  it("refreshes covers once for a merged sync batch", async () => {
    vi.useFakeTimers();
    setLibraryRootId("root-a");
    const refreshCovers = vi.fn();
    setSyncBatchCoverRefresh(refreshCovers);
    const dispose = startLibraryEvents();
    await vi.advanceTimersByTimeAsync(0);

    echoTest.emit("library://invalidated", batch("batch-1", "root-a"));
    echoTest.emit("library://invalidated", batch("batch-2", "root-a"));
    await vi.advanceTimersByTimeAsync(200);

    expect(refreshCovers).toHaveBeenCalledTimes(1);
    dispose();
  });

  it("discards a queued sync batch when the active library root changes", async () => {
    vi.useFakeTimers();
    setLibraryRootId("root-a");
    const listener = vi.fn();
    const stop = subscribeLibraryInvalidations(listener);
    const dispose = startLibraryEvents();
    await vi.advanceTimersByTimeAsync(0);

    echoTest.emit("library://invalidated", batch("batch-1", "root-a"));
    setLibraryRootId("root-b");
    await vi.advanceTimersByTimeAsync(200);

    expect(listener).not.toHaveBeenCalled();
    dispose();
    stop();
  });

  it("ignores sync batches belonging to another library root", async () => {
    vi.useFakeTimers();
    setLibraryRootId("root-b");
    const listener = vi.fn();
    const stop = subscribeLibraryInvalidations(listener);
    const dispose = startLibraryEvents();
    await vi.advanceTimersByTimeAsync(0);

    echoTest.emit("library://invalidated", batch("batch-1", "root-a"));
    await vi.advanceTimersByTimeAsync(200);

    expect(listener).not.toHaveBeenCalled();
    dispose();
    stop();
  });
});

function batch(batchId: string, libraryRootId: string) {
  return { reason: "sync-resource-publication", libraryRootId, batchId };
}
