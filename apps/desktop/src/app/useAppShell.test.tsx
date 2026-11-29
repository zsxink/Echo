import { SYNC_STATUS_EVENT } from "../ipc/ipc-types.generated";
import { invoke } from "@tauri-apps/api/core";
import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { useAppShell } from "./useAppShell";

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
  // @ts-expect-error -- provided by the shared Tauri test fixture
  const echo = globalThis.__echoTest;
  echo.setInvoke("sync_status", changed);
  echo.setInvoke("library_counts", { all: 3, favorites: 0, recent: 0, artists: 1, albums: 1 });
  const countReads = () =>
    vi.mocked(invoke).mock.calls.filter(([command]) => command === "library_counts").length;
  const before = countReads();
  renderHook(() => useAppShell());
  await waitFor(() => expect(countReads()).toBe(before + 1));
  await act(async () => {
    echo.emit(SYNC_STATUS_EVENT, changed);
    echo.emit(SYNC_STATUS_EVENT, { ...changed, sessionId: 1, eventSequence: 90 });
  });
  expect(countReads()).toBe(before + 1);
  await act(async () => {
    echo.emit(SYNC_STATUS_EVENT, { ...changed, eventSequence: 6 });
  });
  expect(countReads()).toBe(before + 2);
});
