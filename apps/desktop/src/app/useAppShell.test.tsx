import { SYNC_STATUS_EVENT } from "../ipc/ipc-types.generated";
import { invoke } from "@tauri-apps/api/core";
import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { useAppShell } from "./useAppShell";
import { LIBRARY_INVALIDATED_EVENT } from "../ipc/ipc-types.generated";
import { setLibraryRootId, startLibraryEvents } from "../features/library/libraryInvalidation";
import { useSongs } from "../features/library/useSongs";
import { getLibraryCountsSnapshot } from "../features/library/libraryCounts";

const echo = (
  globalThis as unknown as {
    __echoTest: {
      setInvoke(command: string, value: unknown): void;
      emit(event: string, payload: unknown): void;
    };
  }
).__echoTest;

beforeEach(() => {
  setLibraryRootId(null);
});

describe("useAppShell collection navigation", () => {
  it("records the source view and switches to the target directory", () => {
    const { result } = renderHook(() => useAppShell());
    act(() => result.current.selectView("playlist", "playlist-1"));

    act(() => result.current.openCollection({ kind: "album", albumKey: "abbey road" }));

    expect(result.current.libraryView).toBe("albums");
    expect(result.current.activePlaylistId).toBeNull();
    expect(result.current.collectionTarget).toEqual({
      kind: "album",
      albumKey: "abbey road",
    });
    expect(result.current.collectionSource).toEqual({
      view: "playlist",
      playlistId: "playlist-1",
    });
  });

  it("keeps the first source when targets are clicked in quick succession", () => {
    const { result } = renderHook(() => useAppShell());
    act(() => result.current.selectView("favorites"));

    act(() => result.current.openCollection({ kind: "artist", artistKey: "artist-a" }));
    act(() => result.current.openCollection({ kind: "album", albumKey: "album-b" }));

    expect(result.current.collectionTarget).toEqual({ kind: "album", albumKey: "album-b" });
    expect(result.current.collectionSource).toEqual({ view: "favorites", playlistId: null });
  });

  it("consumes only the target and keeps the source for the return", () => {
    const { result } = renderHook(() => useAppShell());
    act(() => result.current.selectView("recent"));
    act(() => result.current.openCollection({ kind: "artist", artistKey: "artist-a" }));

    act(() => result.current.consumeCollectionTarget());

    expect(result.current.collectionTarget).toBeNull();
    expect(result.current.collectionSource).toEqual({ view: "recent", playlistId: null });
  });

  it("selectView clears an unconsumed target and the source", () => {
    const { result } = renderHook(() => useAppShell());
    act(() => result.current.openCollection({ kind: "artist", artistKey: "artist-a" }));

    act(() => result.current.selectView("all"));

    expect(result.current.collectionTarget).toBeNull();
    expect(result.current.collectionSource).toBeNull();
  });

  it("returnToSource restores the recorded view and playlist", () => {
    const { result } = renderHook(() => useAppShell());
    act(() => result.current.selectView("playlist", "playlist-1"));
    act(() => result.current.openCollection({ kind: "artist", artistKey: "artist-a" }));
    act(() => result.current.consumeCollectionTarget());

    act(() => result.current.returnToSource());

    expect(result.current.libraryView).toBe("playlist");
    expect(result.current.activePlaylistId).toBe("playlist-1");
    expect(result.current.collectionSource).toBeNull();
  });

  it("entering a directory directly produces no source record", () => {
    const { result } = renderHook(() => useAppShell());

    act(() => result.current.selectView("artists"));

    expect(result.current.collectionTarget).toBeNull();
    expect(result.current.collectionSource).toBeNull();
  });
});

it("refreshes the catalog once when the startup read and events repeat one sync result", async () => {
  const changed = {
    enabled: true,
    state: "connected",
    sessionId: 2,
    eventSequence: 5,
    localRoot: "root-a",
    libraryId: "library-a",
    catalogChanged: true,
  };
  echo.setInvoke("sync_status", changed);
  echo.setInvoke("library_counts", { all: 3, favorites: 0, recent: 0, artists: 1, albums: 1 });
  echo.setInvoke("library_status", {
    configured: true,
    readOnly: false,
    unavailable: false,
    scanning: false,
    activeRoot: "root-a",
  });
  const countReads = () =>
    vi.mocked(invoke).mock.calls.filter(([command]) => command === "library_counts").length;
  const before = countReads();
  renderHook(() => useAppShell());
  await waitFor(() => expect(countReads()).toBe(before + 2));
  await act(async () => {
    echo.emit(SYNC_STATUS_EVENT, changed);
    echo.emit(SYNC_STATUS_EVENT, { ...changed, sessionId: 1, eventSequence: 90 });
  });
  expect(countReads()).toBe(before + 2);
  await act(async () => {
    echo.emit(SYNC_STATUS_EVENT, { ...changed, eventSequence: 6 });
  });
  await waitFor(() => expect(countReads()).toBe(before + 4));
});

function syncStatus(overrides: Record<string, unknown> = {}) {
  return {
    enabled: true,
    role: "peer",
    state: "syncing",
    sessionIntent: "enabled",
    restoreAttempts: 0,
    restoreExhausted: false,
    sessionId: 1,
    eventSequence: 1,
    catalogChanged: false,
    libraryId: "library-a",
    localRoot: "root-a",
    address: null,
    lastError: null,
    pendingChanges: null,
    pendingUploads: null,
    pendingDownloads: null,
    ...overrides,
  };
}

function batch(batchId: string, libraryRootId = "root-a") {
  return { reason: "sync-resource-publication", libraryRootId, batchId };
}

async function settle() {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(0);
  });
}

it("refreshes committed batches while sync is still running and keeps the cycle-final fallback", async () => {
  vi.useFakeTimers();
  const stopLibraryEvents = startLibraryEvents();
  try {
    echo.setInvoke("sync_status", syncStatus());
    echo.setInvoke("library_status", {
      configured: true,
      readOnly: false,
      unavailable: false,
      scanning: false,
      activeRoot: "root-a",
    });
    echo.setInvoke("all_songs", { items: [{ id: "new-song" }], isLast: true });
    echo.setInvoke("playlists", []);
    echo.setInvoke("song_cover_keys", {});
    echo.setInvoke("library_counts", { all: 3, favorites: 0, recent: 0, artists: 1, albums: 1 });
    const countReads = () =>
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "library_counts").length;
    renderHook(() => useAppShell());
    await settle();
    setLibraryRootId("root-a");
    const before = countReads();

    await act(async () => {
      echo.emit(LIBRARY_INVALIDATED_EVENT, batch("batch-1"));
      echo.emit(LIBRARY_INVALIDATED_EVENT, batch("batch-2"));
    });
    expect(countReads()).toBe(before);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(200);
    });
    await settle();
    expect(countReads()).toBe(before + 1);
    expect(getLibraryCountsSnapshot().all).toBe(3);

    await act(async () => {
      echo.emit(
        SYNC_STATUS_EVENT,
        syncStatus({ state: "failed", eventSequence: 2, lastError: "later batch failed" }),
      );
    });
    expect(countReads()).toBe(before + 1);

    await act(async () => {
      echo.emit(
        SYNC_STATUS_EVENT,
        syncStatus({ state: "connected", eventSequence: 3, catalogChanged: true }),
      );
    });
    expect(countReads()).toBe(before + 3);
  } finally {
    stopLibraryEvents();
    setLibraryRootId(null);
    vi.useRealTimers();
  }
});

it("does not refresh a queued batch for the previous library root", async () => {
  vi.useFakeTimers();
  try {
    echo.setInvoke("sync_status", syncStatus());
    renderHook(() => useAppShell());
    await settle();
    setLibraryRootId("root-a");
    const before = vi
      .mocked(invoke)
      .mock.calls.filter(([command]) => command === "library_counts").length;

    await act(async () => {
      echo.emit(LIBRARY_INVALIDATED_EVENT, batch("old-batch"));
    });
    setLibraryRootId("root-b");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(200);
      echo.emit(LIBRARY_INVALIDATED_EVENT, batch("old-batch"));
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(200);
    });

    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "library_counts"),
    ).toHaveLength(before);
  } finally {
    setLibraryRootId(null);
    vi.useRealTimers();
  }
});

it.each(["reject", "hang"] as const)(
  "reloads songs independently when cycle-final library_counts %s",
  async (mode) => {
    vi.useFakeTimers();
    try {
      let finishCounts!: (value: unknown) => void;
      let countCalls = 0;
      const counts = { all: 3, favorites: 0, recent: 0, artists: 1, albums: 1 };
      echo.setInvoke("library_counts", () => {
        countCalls += 1;
        if (mode === "reject") return Promise.reject(new Error("counts failed"));
        return new Promise((resolve) => (finishCounts = resolve));
      });
      echo.setInvoke(
        "sync_status",
        syncStatus({ state: "connected", eventSequence: 2, catalogChanged: true }),
      );
      echo.setInvoke("all_songs", { items: [{ id: "cycle-final-song" }], isLast: true });
      echo.setInvoke("library_status", {
        configured: true,
        readOnly: false,
        unavailable: false,
        scanning: false,
        activeRoot: "root-a",
      });
      const songsBeforeRefresh = vi
        .mocked(invoke)
        .mock.calls.filter(([command]) => command === "all_songs").length;
      renderHook(() => {
        useAppShell();
        useSongs({
          view: "all",
          search: "",
          sort: { field: "addedAt", direction: "desc" },
          inFavorites: false,
          root: "root-a",
          readOnly: false,
        });
      });
      await settle();
      expect(countCalls).toBe(2);

      // The invalidation fan-out is synchronous: a pending/rejected count query
      // cannot hold up the song-list subscription.
      await act(async () => {
        echo.emit(
          SYNC_STATUS_EVENT,
          syncStatus({ state: "connected", eventSequence: 3, catalogChanged: true }),
        );
        await vi.advanceTimersByTimeAsync(0);
      });
      expect(countCalls).toBeGreaterThan(2);
      expect(
        vi.mocked(invoke).mock.calls.filter(([command]) => command === "all_songs").length,
      ).toBeGreaterThan(songsBeforeRefresh);
      if (mode === "hang") {
        await act(async () => finishCounts(counts));
      }
    } finally {
      vi.useRealTimers();
    }
  },
);
