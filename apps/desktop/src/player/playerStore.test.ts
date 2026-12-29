/**
 * Task 11.1 — the player store is a `useSyncExternalStore` boundary driven by
 * the desktop `player://snapshot` event. `startPlayerEvents()` must subscribe
 * that event and forward each server snapshot into `playerStore.publish()`,
 * so the UI never fabricates a final value.
 *
 * Issue #112 — the position stream carries the transport state only. The
 * queue projection and the effects snapshot travel on their own events, so a
 * position frame must not rebuild the queue array.
 */

import {
  PLAYER_EFFECTS_EVENT,
  PLAYER_QUEUE_EVENT,
  PLAYER_SNAPSHOT_EVENT,
} from "../ipc/ipc-types.generated";
import { act, render } from "@testing-library/react";
import { createElement } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { EffectsSnapshotDto, UiQueueProjection } from "../ipc/ipc-types.generated";

import {
  playerStore,
  startPlayerEvents,
  usePlayerSnapshot,
  type UiPlayerSnapshot,
} from "./playerStore";

// Override the test setup's inert `listen` with one that captures the handler
// per event, so the test can drive the subscription like the real desktop.
const { listeners, listenOrder } = vi.hoisted(() => ({
  listeners: new Map<string, (payload: unknown) => void>(),
  listenOrder: [] as string[],
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (event: string, cb: (e: { payload: unknown }) => void) => {
    listenOrder.push(event);
    listeners.set(event, (payload) => cb({ payload }));
    return () => {
      listeners.delete(event);
    };
  }),
}));

function makeSnapshot(overrides: Partial<UiPlayerSnapshot> = {}): UiPlayerSnapshot {
  return {
    state: "stopped",
    position: null,
    duration: null,
    volume: 1,
    muted: false,
    currentQueueEntryId: null,
    currentSongId: null,
    queueLen: 0,
    mode: "sequential",
    currentTitle: null,
    currentCanImport: false,
    queueRevision: 0,
    ...overrides,
  };
}

function makeProjection(revision: number, entries = 3): UiQueueProjection {
  return {
    revision,
    entries: Array.from({ length: entries }, (_, index) => ({
      entryId: `e${index}`,
      songId: `s${index}`,
      title: `song ${index}`,
      isCurrent: index === 0,
      failed: false,
      blocked: false,
      canImport: false,
      artist: "Echo",
      durationS: 100,
      coverKey: null,
    })),
  };
}

describe("playerStore task 11.1", () => {
  it("publish() replaces the authoritative snapshot in the external store", () => {
    const snap = makeSnapshot({ state: "playing", position: 12.5, currentSongId: "s1" });
    playerStore.publish(snap);
    expect(playerStore.getSnapshot()).toEqual(snap);
    expect(playerStore.getSnapshot().state).toBe("playing");
  });

  it("startPlayerEvents subscribes the player://snapshot event into the store", async () => {
    const unlisten = await startPlayerEvents();
    const handler = listeners.get(PLAYER_SNAPSHOT_EVENT);
    expect(handler).toBeDefined();
    expect(listeners.has(PLAYER_SNAPSHOT_EVENT)).toBe(true);

    const playing = makeSnapshot({ state: "playing", currentSongId: "s-abc" });
    handler?.(playing);
    expect(playerStore.getSnapshot().state).toBe("playing");
    expect(playerStore.getSnapshot().currentSongId).toBe("s-abc");

    // A later snapshot can move the state (pause), proving the store follows
    // the server rather than caching a stale value.
    handler?.(makeSnapshot({ state: "paused" }));
    expect(playerStore.getSnapshot().state).toBe("paused");

    await unlisten();
    expect(listeners.has(PLAYER_SNAPSHOT_EVENT)).toBe(false);
  });

  it("accepts numeric position ticks only for a live, matching playing snapshot", async () => {
    const renderer = window as Window & {
      __echoPlaybackPosition?: (pair: [number, number]) => void;
    };
    const start = makeSnapshot({ state: "playing", queueRevision: 7, position: 10 });
    playerStore.publish(start);
    const stop = await startPlayerEvents();
    const tick = renderer.__echoPlaybackPosition!;
    // A matching revision in the store from an older subscription is not a baseline.
    tick([7, 11]);
    expect(playerStore.getSnapshot()).toEqual(start);

    const full = listeners.get(PLAYER_SNAPSHOT_EVENT)!;
    full(start);
    tick([7, 10.1]);
    expect(playerStore.getSnapshot()).toEqual({ ...start, position: 10.1 });
    tick([7, 0.5]); // backward seek
    tick([8, 14]);
    tick([7, -1]);
    tick([7, Number.NaN]);
    tick([7, Number.POSITIVE_INFINITY]);
    expect(playerStore.getSnapshot()).toEqual({ ...start, position: 0.5 });

    const next = { ...start, queueRevision: 8, currentTitle: "next" };
    full(next);
    tick([7, 16]);
    expect(playerStore.getSnapshot()).toEqual(next);
    tick([8, 11]);
    expect(playerStore.getSnapshot()).toEqual({ ...next, position: 11 });
    full({ ...next, state: "paused" });
    tick([8, 17]);
    expect(playerStore.getSnapshot()).toEqual({ ...next, state: "paused" });

    full(next);
    stop();
    expect(renderer.__echoPlaybackPosition).toBeUndefined();
    tick([8, 18]);
    const stopAgain = await startPlayerEvents();
    renderer.__echoPlaybackPosition!([8, 19]);
    expect(playerStore.getSnapshot()).toEqual(next);
    listeners.get(PLAYER_SNAPSHOT_EVENT)!(start);
    renderer.__echoPlaybackPosition!([7, 12]);
    expect(playerStore.getSnapshot()).toEqual({ ...start, position: 12 });
    stopAgain();
  });
});

describe("split playback streams (issue #112)", () => {
  beforeEach(() => {
    listenOrder.length = 0;
    listeners.clear();
    playerStore.stateForRender().update((state) => ({
      ...state,
      queue: { revision: 0, entries: [] },
    }));
  });

  it("subscribes the queue and effects streams before the position stream", async () => {
    // The queue projection and the effects snapshot are change-driven: a
    // listener that attaches after the first position frame would miss the
    // state that is already current (DP-R22).
    await startPlayerEvents();
    expect(listenOrder).toEqual([PLAYER_QUEUE_EVENT, PLAYER_EFFECTS_EVENT, PLAYER_SNAPSHOT_EVENT]);
  });

  it("cleans up a partial registration and allows a fresh startup", async () => {
    const { listen } = await import("@tauri-apps/api/event");
    const { invoke } = await import("@tauri-apps/api/core");
    const register = vi.mocked(listen);
    const failure = new Error("effects registration failed");
    const existingRegistration = register.getMockImplementation()!;
    register.mockImplementationOnce(existingRegistration).mockRejectedValueOnce(failure);
    vi.mocked(invoke).mockClear();

    await expect(startPlayerEvents()).rejects.toBe(failure);
    expect(listeners.size).toBe(0);
    expect(invoke).not.toHaveBeenCalledWith("player_sync", {});

    const stop = await startPlayerEvents();
    expect([...listeners.keys()]).toEqual([
      PLAYER_QUEUE_EVENT,
      PLAYER_EFFECTS_EVENT,
      PLAYER_SNAPSHOT_EVENT,
    ]);
    expect(invoke).toHaveBeenCalledWith("player_sync", {});
    stop();
    expect(listeners.size).toBe(0);
  });

  it("asks the desktop to re-publish the queue and effects on startup", async () => {
    const { invoke } = await import("@tauri-apps/api/core");
    await startPlayerEvents();
    expect(invoke).toHaveBeenCalledWith("player_sync", {});
  });

  it("keeps the queue array identical while the position stream runs", async () => {
    // The whole point of the split: the 10 Hz position frames must not rebuild
    // the queue array, so a queue panel that renders from it does not
    // re-render ten times a second (DP-R19).
    await startPlayerEvents();
    listeners.get(PLAYER_QUEUE_EVENT)?.(makeProjection(1));
    const published = playerStore.getQueue();
    expect(published.entries).toHaveLength(3);

    for (let frame = 0; frame < 10; frame += 1) {
      listeners.get(PLAYER_SNAPSHOT_EVENT)?.(
        makeSnapshot({ state: "playing", position: frame, queueRevision: 1, queueLen: 3 }),
      );
    }

    expect(playerStore.getQueue()).toBe(published);
    expect(playerStore.getQueue().entries).toBe(published.entries);
    expect(playerStore.getSnapshot().position).toBe(9);
  });

  it("ignores a queue projection that is not newer than the applied one", async () => {
    // A `player_sync` reply can arrive after the event it duplicates; the
    // older revision must not replace the newer projection (DP-R19).
    await startPlayerEvents();
    listeners.get(PLAYER_QUEUE_EVENT)?.(makeProjection(7, 5));
    listeners.get(PLAYER_QUEUE_EVENT)?.(makeProjection(3, 2));
    expect(playerStore.getQueue().revision).toBe(7);
    expect(playerStore.getQueue().entries).toHaveLength(5);
  });

  it("applies a newer queue projection as a whole", async () => {
    await startPlayerEvents();
    listeners.get(PLAYER_QUEUE_EVENT)?.(makeProjection(1, 2));
    listeners.get(PLAYER_QUEUE_EVENT)?.(makeProjection(2, 4));
    expect(playerStore.getQueue().revision).toBe(2);
    expect(playerStore.getQueue().entries).toHaveLength(4);
  });
});

function effectsSnapshot(snapshotSequence?: number): EffectsSnapshotDto {
  const curve = { gainsDb: Array(10).fill(0), preampMode: "auto" as const, requestedPreampDb: 0 };
  return {
    snapshotSequence,
    document: {
      schemaVersion: 1,
      registryVersion: 1,
      userPresets: [],
      selection: { kind: "draft" },
      retainedPayload: { kind: "eq", ...curve },
      draft: curve,
      requestedEnabled: true,
    },
    runtime: {
      revision: 4,
      playbackEpoch: 2,
      persistenceStatus: "unsaved",
      applied: "pending",
      effectivePreampDb: null,
      activeBands: [],
      processingRate: null,
      channelLayout: null,
      reason: null,
    },
    presets: [],
    responsePoints: [],
    referenceResponse: true,
    safePreampDb: 0,
  };
}

describe("effects snapshot ordering", () => {
  beforeEach(() => {
    playerStore.stateForRender().update((state) => ({ ...state, effects: null }));
  });

  it("rejects delayed CRUD replies and queries at the same audio revision and epoch", () => {
    const oldQuery = effectsSnapshot(1);
    const curve = oldQuery.document.draft!;
    const saved: EffectsSnapshotDto = {
      ...oldQuery,
      snapshotSequence: 2,
      document: {
        ...oldQuery.document,
        draft: null,
        selection: { kind: "preset", id: "user:one" },
        userPresets: [{ id: "user:one", name: "Saved", curve }],
      },
      presets: [
        {
          id: "user:one",
          name: "Saved",
          description: "",
          source: "user",
          payload: { kind: "eq", ...curve },
        },
      ],
    };
    const renamed: EffectsSnapshotDto = {
      ...saved,
      snapshotSequence: 3,
      document: { ...saved.document, userPresets: [{ id: "user:one", name: "Renamed", curve }] },
      presets: [{ ...saved.presets[0], name: "Renamed" }],
    };
    const deleted: EffectsSnapshotDto = {
      ...renamed,
      snapshotSequence: 4,
      document: { ...renamed.document, selection: { kind: "none" }, userPresets: [] },
      presets: [],
    };
    playerStore.publishEffects(renamed);
    playerStore.publishEffects(saved);
    playerStore.publishEffects(oldQuery);
    expect(playerStore.getEffects()).toEqual(renamed);
    playerStore.publishEffects(deleted);
    playerStore.publishEffects(renamed);
    expect(playerStore.getEffects()).toEqual(deleted);
  });

  it("accepts later metadata and persistence while retaining terminal audio facts", () => {
    const pending = effectsSnapshot(1);
    const applied: EffectsSnapshotDto = {
      ...pending,
      referenceResponse: false,
      responsePoints: [{ frequencyHz: 1000, gainDb: -3 }],
      safePreampDb: -3,
      editableBands: Array(10).fill(true),
      responseRate: 48_000,
      runtime: {
        ...pending.runtime,
        applied: "applied",
        effectivePreampDb: -3,
        processingRate: 48_000,
        channelLayout: "stereo",
        activeBands: Array(10).fill(true),
      },
    };
    const metadata: EffectsSnapshotDto = {
      ...pending,
      snapshotSequence: 2,
      recoveryReason: "protected document",
      document: {
        ...pending.document,
        userPresets: [{ id: "user:one", name: "New curve", curve: pending.document.draft! }],
      },
      runtime: { ...pending.runtime, persistenceStatus: "failed" },
    };
    playerStore.publishEffects(applied);
    playerStore.publishEffects(metadata);
    expect(playerStore.getEffects()).toEqual({
      ...metadata,
      runtime: { ...applied.runtime, persistenceStatus: "failed" },
      referenceResponse: applied.referenceResponse,
      responsePoints: applied.responsePoints,
      safePreampDb: applied.safePreampDb,
      editableBands: applied.editableBands,
      responseRate: applied.responseRate,
    });
    playerStore.publishEffects({
      ...metadata,
      snapshotSequence: 3,
      recoveryReason: undefined,
      runtime: { ...metadata.runtime, persistenceStatus: "saved" },
    });
    expect(playerStore.getEffects()?.runtime.applied).toBe("applied");
    expect(playerStore.getEffects()?.runtime.persistenceStatus).toBe("saved");
    expect(playerStore.getEffects()?.recoveryReason).toBeUndefined();
  });

  it("keeps revision and epoch guards for DTOs without a capture sequence", () => {
    const current = effectsSnapshot();
    playerStore.publishEffects(current);
    playerStore.publishEffects({ ...current, runtime: { ...current.runtime, revision: 3 } });
    playerStore.publishEffects({ ...current, runtime: { ...current.runtime, playbackEpoch: 1 } });
    expect(playerStore.getEffects()).toEqual(current);
  });

  it("does not let legacy pending replies replace terminal metadata", () => {
    const pending = effectsSnapshot();
    const terminal: EffectsSnapshotDto = {
      ...pending,
      document: { ...pending.document, selection: { kind: "none" } },
      runtime: { ...pending.runtime, applied: "bypassed", persistenceStatus: "saved" },
    };
    playerStore.publishEffects(terminal);
    playerStore.publishEffects(pending);
    expect(playerStore.getEffects()).toEqual(terminal);
  });
});

/**
 * The snapshot's identity (design §2.5).
 *
 * The desktop publishes a position frame ten times a second. The position is
 * the only field that changes on such a frame, and it travels on its own
 * channel — the shared ticker. The snapshot object therefore keeps its
 * identity while the position advances, so the views that do not care about
 * the position are not re-rendered ten times a second.
 */
describe("snapshot identity (design §2.5)", () => {
  it("keeps the snapshot identity while only the position advances", () => {
    const store = playerStore.stateForRender();
    playerStore.publish(makeSnapshot({ state: "playing", position: 10, duration: 120 }));
    const identity = store.getSnapshot().snapshot;

    playerStore.publish(makeSnapshot({ state: "playing", position: 20, duration: 120 }));
    expect(store.getSnapshot().snapshot).toBe(identity);

    // The position itself is still published — it is the ticker's anchor.
    expect(store.getSnapshot().position).toBe(20);
    expect(playerStore.getSnapshot().position).toBe(20);
  });

  it("replaces the snapshot identity when the content changes", () => {
    const store = playerStore.stateForRender();
    playerStore.publish(makeSnapshot({ state: "playing", position: 10, duration: 120 }));
    const identity = store.getSnapshot().snapshot;

    playerStore.publish(makeSnapshot({ state: "playing", position: 20, duration: 121 }));
    expect(store.getSnapshot().snapshot).not.toBe(identity);

    const next = store.getSnapshot().snapshot;
    playerStore.publish(makeSnapshot({ state: "paused", position: 20, duration: 121 }));
    expect(store.getSnapshot().snapshot).not.toBe(next);
  });

  it("does not re-render a view that does not care about the position", () => {
    let renders = 0;
    function Probe() {
      renders += 1;
      usePlayerSnapshot();
      return null;
    }
    render(createElement(Probe));
    const before = renders;

    act(() => {
      playerStore.publish(makeSnapshot({ state: "playing", position: 10, duration: 120 }));
    });
    // The content changed once, so the view re-rendered once.
    expect(renders).toBe(before + 1);

    act(() => {
      playerStore.publish(makeSnapshot({ state: "playing", position: 20, duration: 120 }));
    });
    // A position-only publish leaves the view alone.
    expect(renders).toBe(before + 1);
  });
});
