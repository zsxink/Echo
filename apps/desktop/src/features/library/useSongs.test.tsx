import { act, renderHook, waitFor } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { useSongs, type SongQuery } from "./useSongs";
import { invalidateLibrary } from "./libraryInvalidation";

const mocks = (
  globalThis as unknown as {
    __echoTest: { setInvoke: (command: string, value: unknown) => void };
  }
).__echoTest;

const query: SongQuery = {
  view: "all",
  search: "",
  sort: { field: "addedAt", direction: "desc" },
  inFavorites: false,
  readOnly: false,
};

describe("useSongs search command", () => {
  beforeEach(() => {
    vi.mocked(invoke).mockClear();
    mocks.setInvoke("all_songs", { items: [], isLast: true, nextCursor: null });
    mocks.setInvoke("search", { items: [], isLast: true, nextCursor: null });
  });

  it("keeps the full query total stable while loading another page", async () => {
    mocks.setInvoke("all_songs", {
      items: Array.from({ length: 200 }, (_, index) => ({ id: `song-${index}` })),
      totalCount: 274,
      isLast: false,
      nextCursor: "cursor-2",
    });
    const { result } = renderHook(() => useSongs(query));
    await waitFor(() => expect(result.current.page.songs).toHaveLength(200));
    expect(result.current.page.totalCount).toBe(274);

    mocks.setInvoke("all_songs", {
      items: [{ id: "song-200" }],
      totalCount: 274,
      isLast: true,
      nextCursor: null,
    });
    await act(async () => result.current.loadMore());

    expect(result.current.page.songs).toHaveLength(201);
    expect(result.current.page.totalCount).toBe(274);
  });

  it("keeps loaded rows and reports a failed continuation", async () => {
    mocks.setInvoke("all_songs", {
      items: [{ id: "song-1" }],
      totalCount: 2,
      isLast: false,
      nextCursor: "cursor-2",
    });
    const { result } = renderHook(() => useSongs(query));
    await waitFor(() => expect(result.current.page.songs).toHaveLength(1));

    mocks.setInvoke("all_songs", new Error("continuation failed"));
    await act(async () => result.current.loadMore());

    await waitFor(() => expect(result.current.error).toBe("加载歌曲失败，请重试"));
    expect(result.current.page.songs.map((song) => song.id)).toEqual(["song-1"]);
    expect(result.current.loading).toBe(false);
  });

  it("restarts from the first page when a continuation cursor conflicts", async () => {
    mocks.setInvoke("all_songs", {
      items: [{ id: "song-1" }],
      totalCount: 2,
      isLast: false,
      nextCursor: "cursor-2",
    });
    const { result } = renderHook(() => useSongs(query));
    await waitFor(() => expect(result.current.page.songs).toHaveLength(1));

    const defaultImplementation = vi.mocked(invoke).getMockImplementation();
    try {
      vi.mocked(invoke).mockImplementation(((command: string, args: { cursor?: unknown }) => {
        if (command === "all_songs" && args.cursor) {
          return Promise.reject(Object.assign(new Error("stale cursor"), { code: "conflict" }));
        }
        if (command === "all_songs") {
          return Promise.resolve({
            items: [{ id: "restarted" }],
            totalCount: 1,
            isLast: true,
            nextCursor: null,
          });
        }
        return Promise.resolve([]);
      }) as never);
      await act(async () => result.current.loadMore());

      await waitFor(() => expect(result.current.page.songs[0]?.id).toBe("restarted"));
      expect(result.current.page.isLast).toBe(true);
      expect(result.current.error).toBeNull();
      expect(invoke).toHaveBeenCalledWith("all_songs", expect.objectContaining({ cursor: null }));
    } finally {
      if (defaultImplementation) vi.mocked(invoke).mockImplementation(defaultImplementation);
    }
  });

  it("uses the filtered favorites search total", async () => {
    mocks.setInvoke("search", {
      items: [{ id: "favorite-1" }],
      totalCount: 241,
      isLast: false,
      nextCursor: "favorites-next",
    });
    const { result } = renderHook(() =>
      useSongs({ ...query, view: "favorites", inFavorites: true, search: "爵士" }),
    );

    await waitFor(() => expect(result.current.page.songs).toHaveLength(1));
    expect(result.current.page.totalCount).toBe(241);
  });

  it("uses Tauri's camelCase argument name for the favorites filter", async () => {
    const { rerender } = renderHook(({ value }) => useSongs(value), {
      initialProps: { value: query },
    });

    await waitFor(() => expect(invoke).toHaveBeenCalledWith("all_songs", expect.anything()));
    act(() => rerender({ value: { ...query, search: "Echo" } }));

    await waitFor(() => expect(invoke).toHaveBeenCalledWith("search", expect.anything()));
    const calls = (invoke as unknown as { mock: { calls: unknown[][] } }).mock.calls;
    const [, payload] = calls.find(([command]) => command === "search")!;
    expect(payload).toMatchObject({
      query: "Echo",
      inFavorites: false,
      sort: "addedAt:desc",
      cursor: null,
      limit: 200,
    });
    expect(payload).not.toHaveProperty("in_favorites");
  });

  it("discards a delayed old-root response after the active root changes", async () => {
    let resolveOld!: (value: unknown) => void;
    const oldReply = new Promise((resolve) => {
      resolveOld = resolve;
    });
    vi.mocked(invoke)
      .mockImplementationOnce(() => oldReply as never)
      .mockResolvedValueOnce({
        items: [{ id: "new-root-song", title: "新资料库" }],
        isLast: true,
        nextCursor: null,
      } as never);

    const { result, rerender } = renderHook(({ value }) => useSongs(value), {
      initialProps: { value: { ...query, root: "root-old" } },
    });
    await waitFor(() => expect(invoke).toHaveBeenCalled());
    act(() => rerender({ value: { ...query, root: "root-new" } }));
    await waitFor(() => expect(result.current.page.songs[0]?.id).toBe("new-root-song"));

    await act(async () => {
      resolveOld({
        items: [{ id: "old-root-song", title: "旧资料库" }],
        isLast: true,
        nextCursor: null,
      });
      await Promise.resolve();
    });
    expect(result.current.page.songs[0]?.id).toBe("new-root-song");
  });

  it("sends normalized search through the recent view command", async () => {
    mocks.setInvoke("recent", []);
    renderHook(() => useSongs({ ...query, view: "recent", search: "  夜晚  " }));

    await waitFor(() => expect(invoke).toHaveBeenCalledWith("recent", { query: "夜晚" }));
  });

  it("uses the filtered search command for favorites instead of bypassing the query", async () => {
    renderHook(() => useSongs({ ...query, view: "favorites", inFavorites: true, search: "爵士" }));

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("search", {
        query: "爵士",
        inFavorites: true,
        sort: "addedAt:desc",
        cursor: null,
        limit: 200,
      }),
    );
  });

  it("refreshes favorites after a song becomes a favorite", async () => {
    mocks.setInvoke("favorites", {
      items: [{ id: "older", title: "Earlier favorite" }],
      isLast: true,
      nextCursor: null,
    });
    const { result } = renderHook(() =>
      useSongs({ ...query, view: "favorites", inFavorites: true }),
    );

    await waitFor(() =>
      expect(result.current.page.songs.map((song) => song.id)).toEqual(["older"]),
    );
    mocks.setInvoke("favorites", {
      items: [
        { id: "newest", title: "Just favorited" },
        { id: "older", title: "Earlier favorite" },
      ],
      isLast: true,
      nextCursor: null,
    });
    act(() =>
      result.current.patchSong({ id: "newest", title: "Just favorited", favorite: true } as never),
    );

    await waitFor(() =>
      expect(result.current.page.songs.map((song) => song.id)).toEqual(["newest", "older"]),
    );
  });

  it("decrements the favorites total when a committed unfavorite removes a row", async () => {
    mocks.setInvoke("favorites", {
      items: [
        { id: "favorite-1", title: "第一首" },
        { id: "favorite-2", title: "第二首" },
      ],
      totalCount: 2,
      isLast: true,
      nextCursor: null,
    });
    const { result } = renderHook(() =>
      useSongs({ ...query, view: "favorites", inFavorites: true }),
    );

    await waitFor(() => expect(result.current.page.totalCount).toBe(2));
    act(() => result.current.patchSong({ id: "favorite-1", favorite: false } as never));

    expect(result.current.page.songs.map((song) => song.id)).toEqual(["favorite-2"]);
    expect(result.current.page.totalCount).toBe(1);
  });

  it("uses repository order when refreshing a newly favorited song in manual sort", async () => {
    mocks.setInvoke("favorites", {
      items: [{ id: "zebra", title: "Zebra" }],
      isLast: true,
      nextCursor: null,
    });
    const { result } = renderHook(() =>
      useSongs({
        ...query,
        view: "favorites",
        inFavorites: true,
        sort: { field: "title", direction: "asc" },
      }),
    );

    await waitFor(() =>
      expect(result.current.page.songs.map((song) => song.id)).toEqual(["zebra"]),
    );
    mocks.setInvoke("favorites", {
      items: [
        { id: "apple", title: "Apple" },
        { id: "zebra", title: "Zebra" },
      ],
      isLast: true,
      nextCursor: null,
    });
    act(() => result.current.patchSong({ id: "apple", title: "Apple", favorite: true } as never));

    await waitFor(() =>
      expect(result.current.page.songs.map((song) => song.id)).toEqual(["apple", "zebra"]),
    );
  });

  it("refreshes the current view from a sibling-surface library invalidation", async () => {
    mocks.setInvoke("all_songs", { items: [{ id: "before" }], isLast: true, nextCursor: null });
    const { result } = renderHook(() => useSongs(query));
    await waitFor(() => expect(result.current.page.songs[0]?.id).toBe("before"));

    mocks.setInvoke("all_songs", { items: [{ id: "after" }], isLast: true, nextCursor: null });
    act(() => invalidateLibrary());

    await waitFor(() => expect(result.current.page.songs[0]?.id).toBe("after"));
  });
});
