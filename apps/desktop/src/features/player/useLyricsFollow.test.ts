import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useLyricsFollow } from "./useLyricsFollow";

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("useLyricsFollow", () => {
  it("holds indefinitely without timers and resumes only at an explicit boundary", () => {
    const { result, rerender } = renderHook(() => useLyricsFollow());
    expect(result.current.autoScroll).toBe(true);

    act(() => result.current.holdReaderPosition());
    act(() => vi.advanceTimersByTime(6_000));
    rerender();
    expect(result.current.autoScroll).toBe(false);
    expect(vi.getTimerCount()).toBe(0);

    act(() => result.current.resumeAtBoundary());
    expect(result.current.autoScroll).toBe(true);
    expect(vi.getTimerCount()).toBe(0);
  });
});
