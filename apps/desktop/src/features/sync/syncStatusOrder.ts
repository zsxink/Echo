import type { SyncStatus } from "../../ipc/ipc-types.generated";

/**
 * Compare a command reply or event with the last accepted native snapshot.
 * Starting a live session advances its id. Stopping or handing off to a
 * stopped/paused root can keep that id while advancing the event sequence.
 * Equal versions can carry a refreshed persisted intent from a status read,
 * but should never repeat side effects associated with an advance.
 */
export function compareSyncStatus(
  previous: SyncStatus | null,
  next: SyncStatus,
): "stale" | "same" | "advanced" {
  if (!previous || next.sessionId > previous.sessionId) return "advanced";
  if (next.sessionId < previous.sessionId || next.eventSequence < previous.eventSequence) {
    return "stale";
  }
  const rootChanged = previous.localRoot !== next.localRoot;
  if (next.enabled && (!previous.enabled || rootChanged || previous.libraryId !== next.libraryId)) {
    return "stale";
  }
  if (next.eventSequence > previous.eventSequence) return "advanced";
  if (rootChanged || previous.enabled !== next.enabled || previous.libraryId !== next.libraryId) {
    return "stale";
  }
  return "same";
}
