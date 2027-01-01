import { describe, expect, it, vi } from "vitest";
import type {
  NormalizationPreference,
  NormalizationSnapshotDto,
} from "../../ipc/ipc-types.generated";
import { NormalizationStore } from "./normalizationStore";

function snapshot(preference: Partial<NormalizationPreference> = {}): NormalizationSnapshotDto {
  const enabled = preference.enabled ?? false;
  return {
    preference: { schemaVersion: 1, enabled, mode: "track", preampDb: 0, ...preference },
    runtime: { gainDb: 0, status: enabled ? "noTags" : "disabled", reason: null },
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (cause: unknown) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, resolve, reject };
}

function makeStore() {
  const read = vi.fn();
  const write = vi.fn();
  return { store: new NormalizationStore({ read, write }), read, write };
}

describe("normalizationStore reads", () => {
  it("keeps only the newest read response", async () => {
    const { store, read } = makeStore();
    const first = deferred<NormalizationSnapshotDto>();
    const second = deferred<NormalizationSnapshotDto>();
    read.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);

    const firstRefresh = store.refresh();
    const secondRefresh = store.refresh();
    second.resolve(snapshot({ enabled: true }));
    await secondRefresh;
    first.resolve(snapshot());
    await firstRefresh;

    expect(store.getSnapshot()).toMatchObject({
      snapshot: snapshot({ enabled: true }),
      readStatus: "ready",
      error: null,
    });
  });

  it("does not let a read that started before a save overwrite the saved snapshot", async () => {
    const { store, read, write } = makeStore();
    read.mockResolvedValueOnce(snapshot());
    await store.refresh();
    const staleRead = deferred<NormalizationSnapshotDto>();
    read.mockReturnValueOnce(staleRead.promise);
    write.mockResolvedValueOnce(snapshot({ enabled: true }));

    const refreshing = store.refresh();
    await store.update({ enabled: true });
    staleRead.resolve(snapshot());
    await refreshing;

    expect(store.getSnapshot().snapshot?.preference.enabled).toBe(true);
    expect(store.getSnapshot().readStatus).toBe("ready");
  });

  it("retries a failed authoritative read", async () => {
    const { store, read } = makeStore();
    read.mockRejectedValueOnce(new Error("offline"));
    await store.refresh();
    expect(store.getSnapshot()).toMatchObject({ readStatus: "error", error: "read" });

    read.mockResolvedValueOnce(snapshot({ enabled: true }));
    await store.retry();
    expect(store.getSnapshot()).toMatchObject({
      snapshot: snapshot({ enabled: true }),
      readStatus: "ready",
      error: null,
    });
  });

  it("invalidates an unfinished read when reset", async () => {
    const { store, read } = makeStore();
    const pending = deferred<NormalizationSnapshotDto>();
    read.mockReturnValueOnce(pending.promise);
    const refreshing = store.refresh();

    store.reset();
    pending.resolve(snapshot({ enabled: true }));
    await refreshing;

    expect(store.getSnapshot()).toEqual({
      snapshot: null,
      readStatus: "idle",
      saving: false,
      error: null,
    });
  });
});

describe("normalizationStore writes", () => {
  it("composes consecutive requests from the latest intent and ignores an older receipt", async () => {
    const { store, read, write } = makeStore();
    read.mockResolvedValueOnce(snapshot());
    await store.refresh();
    const first = deferred<NormalizationSnapshotDto>();
    const second = deferred<NormalizationSnapshotDto>();
    write.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);

    const firstSave = store.update({ enabled: true });
    const secondSave = store.update({ preampDb: 3 });
    expect(write.mock.calls[1][0]).toEqual({
      schemaVersion: 1,
      enabled: true,
      mode: "track",
      preampDb: 3,
    });

    second.resolve(snapshot({ enabled: true, preampDb: 3 }));
    await secondSave;
    first.resolve(snapshot({ enabled: true }));
    await firstSave;

    expect(store.getSnapshot()).toMatchObject({
      snapshot: snapshot({ enabled: true, preampDb: 3 }),
      saving: false,
      error: null,
    });
  });

  it("retains the confirmed snapshot on save failure and retries the exact request", async () => {
    const { store, read, write } = makeStore();
    read.mockResolvedValueOnce(snapshot());
    await store.refresh();
    write.mockRejectedValueOnce(new Error("read only"));

    await store.update({ enabled: true, mode: "album", preampDb: 1.5 });
    expect(store.getSnapshot()).toMatchObject({
      snapshot: snapshot(),
      saving: false,
      error: "save",
    });

    const saved = snapshot({ enabled: true, mode: "album", preampDb: 1.5 });
    write.mockResolvedValueOnce(saved);
    await store.retry();

    expect(write).toHaveBeenCalledTimes(2);
    expect(write.mock.calls[0][0]).toEqual(write.mock.calls[1][0]);
    expect(store.getSnapshot()).toEqual({
      snapshot: saved,
      readStatus: "ready",
      saving: false,
      error: null,
    });
  });
});
