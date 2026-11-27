import { describe, expect, it } from "vitest";
import type { SyncStatus } from "../../ipc/ipc-types.generated";
import { compareSyncStatus } from "./syncStatusOrder";

const current = {
  enabled: true,
  sessionId: 2,
  eventSequence: 5,
  libraryId: "library-a",
  localRoot: "root-a",
} as SyncStatus;

describe("sync status ordering", () => {
  it("rejects old sessions even when their event sequence is larger", () => {
    expect(compareSyncStatus(current, { ...current, sessionId: 1, eventSequence: 100 })).toBe(
      "stale",
    );
  });
  it("rejects another library inside the same session", () => {
    expect(
      compareSyncStatus(current, { ...current, libraryId: "library-b", eventSequence: 6 }),
    ).toBe("stale");
  });
  it("accepts a new session and rejects an older reply within that session", () => {
    const next = { ...current, sessionId: 3, libraryId: "library-b", eventSequence: 1 };
    expect(compareSyncStatus(current, next)).toBe("advanced");
    expect(compareSyncStatus(current, { ...current, eventSequence: 4 })).toBe("stale");
  });
  it("does not revive a stopped session", () => {
    expect(
      compareSyncStatus(
        { ...current, enabled: false, libraryId: null },
        { ...current, eventSequence: 6 },
      ),
    ).toBe("stale");
  });
  it("accepts a closed root handoff at a higher sequence within the same session", () => {
    const switched = {
      ...current,
      enabled: false,
      localRoot: "root-b",
      libraryId: null,
      eventSequence: 6,
    };
    expect(compareSyncStatus(current, switched)).toBe("advanced");
    expect(compareSyncStatus(switched, current)).toBe("stale");
    expect(compareSyncStatus(switched, { ...current, eventSequence: 7 })).toBe("stale");
    expect(compareSyncStatus(current, { ...switched, eventSequence: 5 })).toBe("stale");
  });

  it("classifies equal versions separately from a new event", () => {
    const stopped = { ...current, enabled: false, sessionIntent: "stopped" as const };
    expect(compareSyncStatus(stopped, { ...stopped, sessionIntent: "paused" })).toBe("same");
  });

  it("adopts the new root's own status from the handoff's new session", () => {
    const switched = {
      enabled: false,
      role: "none",
      state: "disabled",
      sessionId: 3,
      eventSequence: 1,
      catalogChanged: false,
      libraryId: "library-b",
      localRoot: "root-b",
      address: null,
      lastError: null,
      pendingChanges: null,
      pendingUploads: null,
      pendingDownloads: null,
      uploadedBytes: null,
      totalUploadBytes: null,
      downloadedBytes: null,
      totalDownloadBytes: null,
      mediaReady: null,
      sessionIntent: "stopped",
      restoreAttempts: null,
      restoreExhausted: false,
    } as SyncStatus;
    expect(compareSyncStatus(current, switched)).toBe("advanced");
  });
  it("keeps a valid status for a newly selected root that is stopped or paused", () => {
    const previous = {
      ...current,
      enabled: false,
      role: "none",
      state: "disabled",
      sessionId: 4,
      eventSequence: 2,
      libraryId: "library-b",
      localRoot: "root-b",
      sessionIntent: "stopped",
    } as SyncStatus;
    const paused = {
      ...previous,
      state: "paused",
      eventSequence: 3,
      sessionIntent: "paused",
    } as SyncStatus;
    expect(compareSyncStatus(previous, paused)).toBe("advanced");
    expect(compareSyncStatus(previous, { ...previous, eventSequence: 1 })).toBe("stale");
  });
});
