/**
 * The shared playback-position ticker (design §2.1).
 *
 * The ticker owns the window's only position scheduler. These cases
 * pin the contract the renderer depends on:
 *  - one chain for every subscriber, not one per surface;
 *  - the chain parks as soon as the transport stops;
 *  - the chain never starts without a subscriber;
 *  - the fill is driven by a custom property written straight onto the element;
 *  - that property is written at the publish rate, not at frame rate;
 *  - a new authoritative position re-anchors the estimate.
 */

import { beforeEach, afterEach, describe, expect, it, vi } from "vitest";

import { positionTicker } from "./positionTicker";

/** Controllable frames: the chain must be observable without a real clock. */
let frames: Map<number, FrameRequestCallback>;
let nextFrame: number;
let clock: number;

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  frames = new Map();
  nextFrame = 0;
  clock = 1000;
  vi.spyOn(performance, "now").mockImplementation(() => clock);
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
    nextFrame += 1;
    frames.set(nextFrame, callback);
    return nextFrame;
  });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => {
    frames.delete(id);
  });
});

afterEach(() => {
  positionTicker.preview(null);
  positionTicker.setAnchor(anchor(null, false));
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** Run every pending frame, as the browser would. */
function flushFrame(): void {
  const pending = [...frames.entries()];
  frames.clear();
  for (const [, callback] of pending) callback(clock);
}

/** Advance both the timer scheduler and the interpolation clock. */
function advanceTime(ms: number): void {
  clock += ms;
  vi.advanceTimersByTime(ms);
}

function anchor(position: number | null, playing = true) {
  return { playing, position, duration: 100, at: clock };
}

describe("the shared position ticker", () => {
  it("runs one chain for every subscriber in the window", () => {
    const first = vi.fn();
    const second = vi.fn();
    const stopFirst = positionTicker.subscribePosition(first);
    const stopSecond = positionTicker.subscribePosition(second);

    positionTicker.setAnchor(anchor(10));
    // One chain, one frame — two subscribers did not start two chains.
    expect(frames.size).toBe(1);

    clock = 1100;
    flushFrame();
    expect(first).toHaveBeenCalledTimes(1);
    expect(second).toHaveBeenCalledTimes(1);
    // The position advanced by the wall clock since the anchor.
    expect(first).toHaveBeenCalledWith(10.1);
    // And the chain continues as one.
    expect(frames.size).toBe(1);

    stopFirst();
    stopSecond();
    // With nobody listening the chain parks.
    expect(frames.size).toBe(0);
  });

  it("parks the chain as soon as the transport stops", () => {
    const listener = vi.fn();
    const stop = positionTicker.subscribePosition(listener);

    positionTicker.setAnchor(anchor(10));
    expect(frames.size).toBe(1);

    positionTicker.setAnchor(anchor(10, false));
    expect(frames.size).toBe(0);
    // The resting position is published once, so a paused seek still moves
    // the fill and the lyric line.
    expect(listener).toHaveBeenCalledWith(10);

    stop();
  });

  it("never starts a chain without a subscriber", () => {
    positionTicker.setAnchor(anchor(10));
    expect(frames.size).toBe(0);
  });

  it("drives the target element through a custom property", () => {
    const element = document.createElement("span");
    positionTicker.setAnchor(anchor(30));
    const stop = positionTicker.subscribeElement(element, () => 120);

    expect(element.style.getPropertyValue("--play-progress")).toBe("0.25");

    advanceTime(500);
    expect(Number(element.style.getPropertyValue("--play-progress"))).toBeCloseTo(30.5 / 120, 6);

    stop();
  });

  it("writes the fill's custom property at the publish rate, not at frame rate", () => {
    const element = document.createElement("span");
    positionTicker.setAnchor(anchor(30));
    const stop = positionTicker.subscribeElement(element, () => 120);

    let writes = 0;
    let last = element.style.getPropertyValue("--play-progress");
    // A second of frames — the property must not be rewritten on every one.
    for (let step = 0; step < 62; step += 1) {
      advanceTime(16);
      const current = element.style.getPropertyValue("--play-progress");
      if (current === last) continue;
      writes += 1;
      last = current;
    }

    expect(writes).toBeGreaterThanOrEqual(8);
    expect(writes).toBeLessThanOrEqual(13);

    stop();
  });

  it("shows a seek preview immediately and returns to the anchor when released", () => {
    const element = document.createElement("span");
    positionTicker.setAnchor(anchor(30, false));
    const stop = positionTicker.subscribeElement(element, () => 120);

    positionTicker.preview(90);
    expect(Number(element.style.getPropertyValue("--play-progress"))).toBeCloseTo(0.75, 6);

    positionTicker.preview(null);
    expect(Number(element.style.getPropertyValue("--play-progress"))).toBeCloseTo(0.25, 6);

    stop();
  });

  it("writes the fill right away when the position jumps", () => {
    const element = document.createElement("span");
    positionTicker.setAnchor(anchor(30));
    const stop = positionTicker.subscribeElement(element, () => 120);

    // A seek lands as a new anchor; the bar must not wait for the next
    // publish interval to move.
    positionTicker.setAnchor(anchor(90));
    expect(Number(element.style.getPropertyValue("--play-progress"))).toBeCloseTo(90 / 120, 3);

    stop();
  });

  it("keeps publishing element-only progress without requesting animation frames", () => {
    const element = document.createElement("span");
    positionTicker.setAnchor(anchor(10));
    const stop = positionTicker.subscribeElement(element, () => 100);
    expect(frames.size).toBe(0);
    expect(vi.getTimerCount()).toBe(1);
    for (let step = 1; step <= 5; step += 1) {
      advanceTime(100);
      expect(Number(element.style.getPropertyValue("--play-progress"))).toBeCloseTo(
        (10 + step / 10) / 100,
      );
      expect(vi.getTimerCount()).toBe(1);
    }
    stop();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("parks hidden fills and resumes from the newest anchor without stacking timers", () => {
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
    const element = document.createElement("span");
    positionTicker.setAnchor(anchor(10));
    const stop = positionTicker.subscribeElement(element, () => 100);
    advanceTime(50);
    positionTicker.setAnchor(anchor(10.05));
    expect(vi.getTimerCount()).toBe(1);
    advanceTime(50);
    expect(Number(element.style.getPropertyValue("--play-progress"))).toBeCloseTo(0.101, 6);
    hidden.mockReturnValue(true);
    document.dispatchEvent(new Event("visibilitychange"));
    expect(vi.getTimerCount()).toBe(0);
    positionTicker.setAnchor(anchor(30));
    advanceTime(200);
    expect(Number(element.style.getPropertyValue("--play-progress"))).toBeCloseTo(0.101, 6);
    hidden.mockReturnValue(false);
    document.dispatchEvent(new Event("visibilitychange"));
    expect(Number(element.style.getPropertyValue("--play-progress"))).toBeCloseTo(0.302, 6);
    expect(vi.getTimerCount()).toBe(1);
    stop();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("switches between timer and frame listeners and cleans up on pause", () => {
    const element = document.createElement("span");
    positionTicker.setAnchor(anchor(10));
    const stopElement = positionTicker.subscribeElement(element, () => 100);
    const listener = vi.fn();
    const stopListener = positionTicker.subscribePosition(listener);
    expect(vi.getTimerCount()).toBe(0);
    expect(frames.size).toBe(1);
    clock += 16;
    flushFrame();
    expect(listener).toHaveBeenLastCalledWith(10.016);
    stopListener();
    expect(frames.size).toBe(0);
    expect(vi.getTimerCount()).toBe(1);
    positionTicker.setAnchor(anchor(55, false));
    expect(vi.getTimerCount()).toBe(0);
    expect(element.style.getPropertyValue("--play-progress")).toBe("0.55");
    stopElement();
  });

  it("does not restart the frame chain when its last listener unsubscribes during a frame", () => {
    const element = document.createElement("span");
    positionTicker.setAnchor(anchor(10));
    const stopElement = positionTicker.subscribeElement(element, () => 100);
    const stopListener = positionTicker.subscribePosition(() => {
      stopListener();
    });
    clock += 16;
    flushFrame();
    expect(frames.size).toBe(0);
    expect(vi.getTimerCount()).toBe(1);
    advanceTime(100);
    expect(Number(element.style.getPropertyValue("--play-progress"))).toBeCloseTo(0.10116);
    stopElement();
  });

  it("re-anchors the estimate on every authoritative position", () => {
    const listener = vi.fn();
    const stop = positionTicker.subscribePosition(listener);

    positionTicker.setAnchor(anchor(10));
    clock = 1200;
    flushFrame();
    expect(listener).toHaveBeenLastCalledWith(10.2);

    // A seek lands as a new anchor: the estimate restarts from it instead of
    // drifting on from the old one.
    positionTicker.setAnchor(anchor(40));
    clock = 1300;
    flushFrame();
    expect(listener).toHaveBeenLastCalledWith(40.1);

    stop();
  });

  it("publishes no position when the transport has none", () => {
    const listener = vi.fn();
    const stop = positionTicker.subscribePosition(listener);

    positionTicker.setAnchor(anchor(null));
    expect(listener).not.toHaveBeenCalled();

    stop();
  });
});
