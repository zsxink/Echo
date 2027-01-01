import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { bridge } from "../../bridge";
import { useLyrics, type SongLyrics } from "./useLyrics";

interface PendingLyrics {
  resolve: (lyrics: SongLyrics) => void;
}

const lyrics = (text: string): SongLyrics => ({
  source: "embedded",
  timed: true,
  plainText: "",
  lines: [{ seconds: 0, text }],
});

let pending: Map<string, PendingLyrics>;

beforeEach(() => {
  pending = new Map();
  vi.spyOn(bridge, "call").mockImplementation(((command: string, args: { songId: string }) => {
    if (command !== "get_lyrics") throw new Error(`unexpected command: ${command}`);
    return new Promise<SongLyrics>((resolve) => {
      pending.set(args.songId, { resolve });
    });
  }) as never);
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("useLyrics stale response protection", () => {
  it("keeps new-track lyrics when the previous track request resolves late", async () => {
    const { result, rerender } = renderHook(({ songId }) => useLyrics(songId), {
      initialProps: { songId: "old-song" },
    });
    expect(result.current).toBeNull();

    rerender({ songId: "new-song" });
    expect(result.current).toBeNull();
    await act(async () => {
      pending.get("new-song")?.resolve(lyrics("new line"));
    });
    expect(result.current?.lines[0].text).toBe("new line");

    await act(async () => {
      pending.get("old-song")?.resolve(lyrics("stale line"));
    });
    expect(result.current?.lines[0].text).toBe("new line");
  });

  it("ignores an old response that arrives before the new track has lyrics", async () => {
    const { result, rerender } = renderHook(({ songId }) => useLyrics(songId), {
      initialProps: { songId: "old-song" },
    });
    rerender({ songId: "new-song" });

    await act(async () => {
      pending.get("old-song")?.resolve(lyrics("stale line"));
    });
    expect(result.current).toBeNull();

    await act(async () => {
      pending.get("new-song")?.resolve(lyrics("new line"));
    });
    expect(result.current?.lines[0].text).toBe("new line");
  });
});
