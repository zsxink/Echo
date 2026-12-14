import { ExternalStore } from "../../app/externalStore";
import { subscribeScoped } from "../../bridge";
import { LIBRARY_INVALIDATED_EVENT } from "../../ipc/ipc-types.generated";
import { publishSongUpdate, type SongUpdate } from "./songUpdates";

/**
 * A feature-local invalidation signal for catalog mutations that complete
 * outside the component that owns a song query (for example, the player bar).
 * Consumers always re-read their own authoritative view; the counter carries
 * no optimistic song data and therefore cannot cross-contaminate filters.
 */
const libraryInvalidationStore = new ExternalStore(0);
const SYNC_BATCH_TRAILING_MS = 200;
const SYNC_BATCH_REASON = "sync-resource-publication";
let activeLibraryRootId: string | null = null;
let syncBatchDirty = false;
let syncBatchTarget: string | null = null;
let refreshSyncBatchCovers: (() => void) | null = null;

/** Keep cover invalidation independent from the catalog subscriber fan-out. */
export function setSyncBatchCoverRefresh(refresh: (() => void) | null): void {
  refreshSyncBatchCovers = refresh;
}

interface PendingSyncBatch {
  readonly timer: ReturnType<typeof setTimeout>;
  readonly generation: number;
}
let pendingSyncBatch: PendingSyncBatch | null = null;
let syncBatchGeneration = 0;

/** Bind batch notifications to the current root without trusting event order. */
export function setLibraryRootId(rootId: string | null): void {
  if (activeLibraryRootId === rootId) return;
  activeLibraryRootId = rootId;
  refreshSyncBatchCovers = null;
  syncBatchGeneration += 1;
  pendingSyncBatch = null;
  syncBatchDirty = false;
  syncBatchTarget = null;
}

function flushSyncBatches(): void {
  pendingSyncBatch = null;
  // Clear before notifying: a notification raised by a consumer is a new dirty
  // batch and gets its own trailing window.
  syncBatchDirty = false;
  syncBatchTarget = null;
  libraryInvalidationStore.update((revision) => revision + 1);
  refreshSyncBatchCovers?.();
}

function queueSyncBatch(libraryRootId: string): void {
  if (activeLibraryRootId === null || libraryRootId !== activeLibraryRootId) return;
  syncBatchDirty = true;
  syncBatchTarget = libraryRootId;
  if (pendingSyncBatch) return;
  const generation = syncBatchGeneration;
  const timer = setTimeout(() => {
    if (generation !== syncBatchGeneration) return;
    pendingSyncBatch = null;
    if (!syncBatchDirty || syncBatchTarget !== activeLibraryRootId) return;
    flushSyncBatches();
  }, SYNC_BATCH_TRAILING_MS);
  pendingSyncBatch = { timer, generation };
}

/** Notify every mounted library query and count consumer to re-read. */
export function invalidateLibrary(): void {
  if (syncBatchDirty) flushSyncBatches();
  else libraryInvalidationStore.update((revision) => revision + 1);
}

/** Subscribe to catalog invalidations; intended for non-rendering data hooks. */
export function subscribeLibraryInvalidations(listener: () => void): () => void {
  return libraryInvalidationStore.subscribe(listener);
}

/** Test/teardown seam for the feature-owned external state. */
export function resetLibraryInvalidations(): void {
  setLibraryRootId(null);
  libraryInvalidationStore.setSnapshot(0);
}

/**
 * Bridge the shell's cross-window invalidation into this window's store.
 *
 * Each window has its own JavaScript context, so a favorite toggled from the
 * macOS notch player is invisible to the main window's React state. The shell
 * emits `library://invalidated` after a successful catalog mutation and every
 * window re-reads its own authoritative data.
 *
 * Returns a disposer; call once per window at boot.
 */
export function startLibraryEvents(): () => void {
  return subscribeScoped<{
    reason?: string;
    song?: SongUpdate;
    libraryRootId?: string;
    batchId?: string;
  }>(LIBRARY_INVALIDATED_EVENT, (payload) => {
    if (payload?.song) publishSongUpdate(payload.song);
    if (payload?.reason === SYNC_BATCH_REASON) {
      if (payload.libraryRootId && payload.batchId) {
        queueSyncBatch(payload.libraryRootId);
      }
      return;
    }
    invalidateLibrary();
  });
}
