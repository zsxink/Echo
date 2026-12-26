/**
 * Embedded cover art for the UI (内置优先).
 *
 * The scan persists the artwork **embedded in the audio file** as an opaque
 * `cv1-…` asset key, and the desktop's `cover://` protocol resolves that key to
 * bytes (docs/DESIGN.md §2.4). This module is the `useSyncExternalStore` boundary in
 * front of that lookup:
 *
 *  - a song with no embedded artwork is remembered as *asked, none*, so the
 *    caller keeps the prototype's palette placeholder and never re-asks;
 *  - one request carries the whole window, because the lookup is per song and a
 *    list must not issue a command per row;
 *  - ids already asked about (or in flight) are dropped from a request, so a
 *    re-render or a scroll that repeats a window costs no extra round trip;
 *  - unchanged keys do not republish the snapshot, so routine refreshes keep
 *    decoded images stable and a library without artwork stays quiet.
 *
 * Nothing is persisted: artwork is a property of the library. A root switch or
 * explicit rescan clears keys ([`invalidateCovers`]); a sync refresh rechecks
 * keys while keeping current images visible ([`refreshCovers`]). Both bump a
 * *generation*, so `useCoverKeys` re-asks without waiting for a scroll.
 */

import { useEffect, useRef } from "react";

import { bridge } from "../bridge";
import { ExternalStore, useExternalStore } from "./externalStore";

/** One reading of the cache. `generation` changes on invalidation. */
interface CoverSnapshot {
  readonly generation: number;
  /** `songId → asset key`. Only songs that carry artwork appear here. */
  readonly covers: ReadonlyMap<string, string>;
}

const coverStore = new ExternalStore<CoverSnapshot>({ generation: 0, covers: new Map() });
/**
 * How many songs the registry remembers.
 *
 * Both registries are keyed by song id and would otherwise grow with every
 * song the session ever saw — a long listening session walks thousands of
 * ids. The bound keeps the registry small while still covering a large
 * library's worth of artwork keys (design §2.4).
 */
export const COVER_REGISTRY_LIMIT = 2048;

/** Ids already asked about — with or without artwork — so we never re-ask.
 *  A `Map` rather than a `Set`: the insertion order is the recency order the
 *  eviction walks. */
const asked = new Map<string, true>();
/** Request generation per id; stale requests cannot suppress or overwrite a refresh. */
const inFlight = new Map<string, number>();
/** Ask the desktop for any of `songIds` whose artwork is not resolved yet. */
export function requestCovers(songIds: readonly string[]): void {
  const generation = coverStore.getSnapshot().generation;
  const wanted = songIds.filter((id) => !asked.has(id) && inFlight.get(id) !== generation);
  // A song already asked about still counts as used: touching it keeps the
  // recency order honest, so the eviction drops the songs nobody looked at.
  for (const id of songIds) {
    if (!asked.has(id)) continue;
    asked.delete(id);
    asked.set(id, true);
  }
  if (wanted.length === 0) return;
  for (const id of wanted) inFlight.set(id, generation);

  void bridge
    .call("song_cover_keys", { songIds: wanted })
    .then((found) => {
      const snapshot = coverStore.getSnapshot();
      if (snapshot.generation !== generation) return;
      // A shell that cannot answer the command (an older build, a test double
      // with no handler) resolves to a non-object: every song is then
      // artwork-less, which is the same end state as a file with no embedded
      // cover — never a thrown request that loses the whole batch.
      const answer = found ?? {};
      const next = new Map(snapshot.covers);
      let changed = false;
      for (const id of wanted) {
        rememberAsked(id);
        const key = answer[id];
        if (typeof key === "string" && key.length > 0) {
          if (next.get(id) !== key) {
            // Re-insert so the map's order is the recency order.
            next.delete(id);
            next.set(id, key);
            changed = true;
          }
        } else if (next.delete(id)) {
          // A refreshed lookup can confirm that previously indexed artwork
          // was removed. Keep it visible until this authoritative answer lands.
          changed = true;
        }
      }
      // Keep the artwork registry bounded: the oldest entries go first, and
      // their ids leave the "asked" set too, so a song that lost its key can
      // be asked again instead of keeping a placeholder forever.
      while (next.size > COVER_REGISTRY_LIMIT) {
        const oldest = next.keys().next();
        if (oldest.done) break;
        next.delete(oldest.value);
        asked.delete(oldest.value);
        changed = true;
      }
      // No artwork in this window is the common case: republishing an identical
      // map would wake every subscriber for no visible change.
      if (!changed) return;
      coverStore.setSnapshot({ generation: snapshot.generation, covers: next });
    })
    .catch(() => {
      // A failed lookup must not become a retry loop on every render: record the
      // ids as asked so the placeholder stands. A rescan (or a root switch)
      // clears them again.
      if (coverStore.getSnapshot().generation !== generation) return;
      for (const id of wanted) rememberAsked(id);
    })
    .finally(() => {
      for (const id of wanted) {
        if (inFlight.get(id) === generation) inFlight.delete(id);
      }
    });
}

/**
 * Remember an id as asked and keep the registry's bound.
 *
 * The oldest id is dropped first: the map's insertion order is the recency
 * order, and the caller refreshes an id's position whenever it is asked again.
 */
function rememberAsked(id: string): void {
  asked.delete(id);
  asked.set(id, true);
  while (asked.size > COVER_REGISTRY_LIMIT) {
    const oldest = asked.keys().next();
    if (oldest.done) break;
    asked.delete(oldest.value);
  }
}

/** How many entries the registry currently holds. */
export function coverRegistrySize(): { asked: number; covers: number } {
  return { asked: asked.size, covers: coverStore.getSnapshot().covers.size };
}

/**
 * Drop every cached key and force the next render of any window to re-ask:
 * a rescan or a root switch can change the bytes behind an unchanged `SongId`.
 */
export function invalidateCovers(): void {
  asked.clear();
  inFlight.clear();
  const snapshot = coverStore.getSnapshot();
  coverStore.setSnapshot({ generation: snapshot.generation + 1, covers: new Map() });
}

/** Recheck visible artwork after sync without blanking covers already on screen. */
export function refreshCovers(): void {
  asked.clear();
  const snapshot = coverStore.getSnapshot();
  coverStore.setSnapshot({ generation: snapshot.generation + 1, covers: snapshot.covers });
}

/**
 * The artwork keys of the songs currently on screen.
 *
 * The *window* is identified by its id list, not by array identity: a re-render
 * that renders the same songs never re-asks the backend, while a scroll that
 * changes the window does. A song absent from the returned map has no embedded
 * artwork (or has not been answered yet); either way its placeholder stands, and
 * a late answer for one row never reflows the others.
 */
export function useCoverKeys(songIds: readonly string[]): ReadonlyMap<string, string> {
  const current = useExternalStore(coverStore);
  const latest = useRef(songIds);
  latest.current = songIds;
  // Re-ask when the rendered window changes *or* when the cache was invalidated
  // underneath it — the window alone would not change on a rescan.
  const requestKey = `${current.generation}\u0001${songIds.join("\u0000")}`;
  useEffect(() => {
    requestCovers(latest.current);
  }, [requestKey]);
  return current.covers;
}
