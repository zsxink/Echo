/**
 * Player external store (task 10.2 / 11.1).
 *
 * Playback state is **authoritative on the desktop PlayerSnapshot**, which
 * arrives as a throttled IPC event. This module is a `useSyncExternalStore`
 * boundary: it holds the latest snapshot plus a small amount of UI-only
 * transient state (optimistic "pending" volume, the open queue panel), and
 * never fabricates a final value the snapshot has not confirmed.
 *
 * The three-part state split (design §14):
 *  - Core query/mutation state → the feature/application query boundary.
 *  - Player live state → this external store (snapshot-driven).
 *  - UI temp state → local component reducer (menus, focus, lyric scroll).
 *
 * Components render from the snapshot; a rejected command just leaves it
 * unchanged (authoritative rollback lives in the Rust actor, task 8.8).
 */

import { PLAYER_EFFECTS_EVENT, PLAYER_QUEUE_EVENT } from "../ipc/ipc-types.generated";
import { fireAndForget, subscribe } from "../bridge";
import { subscribePlaybackSnapshots } from "../bridge/playbackSnapshots";
import type { UnlistenFn } from "../bridge";
import type {
  UiPlayerSnapshot,
  UiQueueProjection,
  EffectsSnapshotDto,
  SongLyricsDto,
} from "../ipc/ipc-types.generated";
import { ExternalStore, useExternalStore } from "../app/externalStore";
import { positionTicker } from "./positionTicker";

// The event payload is an IPC DTO, so it belongs to the generated contract.
// Re-export from this store for existing presentation consumers while keeping
// Rust's serde shape as the sole source of truth.
export type { UiPlayerSnapshot, UiQueueEntry, UiQueueProjection } from "../ipc/ipc-types.generated";

/** The UI-facing playback state, mirrored from the IPC `PlayerSnapshot`.
 *  The Rust runtime (`runtime::player::UiPlayerSnapshot`) publishes this camelCase
 *  shape via the `player://snapshot` event; the store just adopts it. */
export const EMPTY_SNAPSHOT: UiPlayerSnapshot = {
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
  currentArtist: null,
  currentAlbum: null,
  currentCoverKey: null,
  currentLyrics: null,
  currentCanImport: false,
  queueRevision: 0,
};

/** The snapshot **without** the position.
 *
 * The position is the only field the desktop changes on every 10 Hz frame, and
 * it has its own channel: the shared position ticker interpolates it at frame
 * rate (`player/positionTicker`). Keeping it out of the identity-bearing
 * snapshot is what lets the snapshot's object identity survive a
 * position-only publish — otherwise every subscriber re-rendered ten times a
 * second, dragging the library grid and the playlist view along with it
 * (design §2.5).
 */
export type PlayerSnapshot = Omit<UiPlayerSnapshot, "position">;

/** The store's starting content: the empty snapshot without its position. */
const EMPTY_CONTENT: PlayerSnapshot = {
  state: EMPTY_SNAPSHOT.state,
  duration: EMPTY_SNAPSHOT.duration,
  volume: EMPTY_SNAPSHOT.volume,
  muted: EMPTY_SNAPSHOT.muted,
  currentQueueEntryId: EMPTY_SNAPSHOT.currentQueueEntryId,
  currentSongId: EMPTY_SNAPSHOT.currentSongId,
  queueLen: EMPTY_SNAPSHOT.queueLen,
  mode: EMPTY_SNAPSHOT.mode,
  currentTitle: EMPTY_SNAPSHOT.currentTitle,
  currentArtist: EMPTY_SNAPSHOT.currentArtist,
  currentAlbum: EMPTY_SNAPSHOT.currentAlbum,
  currentCoverKey: EMPTY_SNAPSHOT.currentCoverKey,
  currentLyrics: EMPTY_SNAPSHOT.currentLyrics,
  currentCanImport: EMPTY_SNAPSHOT.currentCanImport,
  queueRevision: EMPTY_SNAPSHOT.queueRevision,
};

/** True when two snapshots carry the same content.
 *
 * Every field is compared by value, and the lyrics payload by content, so a
 * re-serialized but identical payload does not churn the snapshot's identity.
 * The position is deliberately absent: it is the frame-rate channel, not part
 * of the content. */
function sameSnapshotContent(left: PlayerSnapshot, right: PlayerSnapshot): boolean {
  return (
    left.state === right.state &&
    left.duration === right.duration &&
    left.volume === right.volume &&
    left.muted === right.muted &&
    left.currentQueueEntryId === right.currentQueueEntryId &&
    left.currentSongId === right.currentSongId &&
    left.queueLen === right.queueLen &&
    left.mode === right.mode &&
    left.currentTitle === right.currentTitle &&
    (left.currentArtist ?? null) === (right.currentArtist ?? null) &&
    (left.currentAlbum ?? null) === (right.currentAlbum ?? null) &&
    (left.currentCoverKey ?? null) === (right.currentCoverKey ?? null) &&
    left.currentCanImport === right.currentCanImport &&
    left.queueRevision === right.queueRevision &&
    sameLyrics(left.currentLyrics, right.currentLyrics)
  );
}

/** The lyrics payload compared by content, not by object identity. */
function sameLyrics(
  left: SongLyricsDto | null | undefined,
  right: SongLyricsDto | null | undefined,
): boolean {
  const a = left ?? null;
  const b = right ?? null;
  if (a === b) return true;
  if (!a || !b) return false;
  if (a.source !== b.source || a.timed !== b.timed || a.plainText !== b.plainText) return false;
  if (a.lines.length !== b.lines.length) return false;
  return a.lines.every((line, index) => {
    const other = b.lines[index];
    return line.seconds === other.seconds && line.text === other.text;
  });
}

/** The queue projection before the desktop has published one.
 *
 * The queue travels on its own event and only when it changed, so the store
 * holds it separately from the position stream: a position frame must not
 * rebuild the queue array (issue #112). */
export const EMPTY_QUEUE: UiQueueProjection = {
  revision: 0,
  entries: [],
};

/** Transient UI state that must never drive a fake success. */
interface PlayerUiState {
  /** A command we are awaiting a snapshot confirmation for (pending).
   *  A rejected command simply leaves the snapshot untouched. */
  pending: "play" | "pause" | "next" | "previous" | "seek" | null;
  /** The queue panel is open or not (component-local, kept here for the
   *  overlay stack). */
  queueOpen: boolean;
  effectsOpen: boolean;
  effectsTab: "presets" | "equalizer";
  /** The immersive player is expanded or not (task 11.3, kept here so the
   *  overlay stack and the player bar share the same flag). */
  immersiveOpen: boolean;
  /** The lyrics focus mode is on (task 11.6): hides non-essential cover/meta,
   *  leaves the lyrics as the primary reading area. Kept in the overlay stack
   *  so Escape closes the topmost surface only. */
  focusOpen: boolean;
}

interface PlayerStoreState {
  /** The identity-bearing snapshot: its object identity changes only when the
   *  snapshot's *content* changes, never on a position-only publish. */
  readonly snapshot: PlayerSnapshot;
  /** The latest position, updated on every publish (10 Hz). */
  readonly position: number | null;
  readonly queue: UiQueueProjection;
  readonly effects: EffectsSnapshotDto | null;
  readonly ui: PlayerUiState;
  readonly publishedAt: number;
}

class PlayerStore {
  private readonly state = new ExternalStore<PlayerStoreState>({
    snapshot: EMPTY_CONTENT,
    position: null,
    queue: EMPTY_QUEUE,
    effects: null,
    ui: {
      pending: null,
      queueOpen: false,
      effectsOpen: false,
      effectsTab: "presets",
      immersiveOpen: false,
      focusOpen: false,
    },
    publishedAt: 0,
  });

  /** The snapshot as the IPC contract publishes it: the content plus the
   *  latest position. Imperative readers (the global hotkeys) need the
   *  position; renderers use `usePlayerSnapshot`, which leaves it out. */
  getSnapshot(): UiPlayerSnapshot {
    const { snapshot, position } = this.state.getSnapshot();
    return { ...snapshot, position };
  }

  getUi(): PlayerUiState {
    return this.state.getSnapshot().ui;
  }

  /** Publish a snapshot received from the Desktop (via the bridge).
   *
   * The position stream carries the transport state only: the queue and the
   * effects travel on their own events, so a position frame never rebuilds
   * them (issue #112).
   *
   * The snapshot's object identity only changes when its **content** changes.
   * A frame that merely advances the position keeps the identity, so the
   * views that do not care about the position (the player bar, the library
   * grid, the playlist view) do not re-render ten times a second
   * (design §2.5). */
  publish(snapshot: UiPlayerSnapshot): void {
    const { position, ...content } = snapshot;
    const at = performance.now();
    this.state.update((current) => ({
      ...current,
      snapshot: sameSnapshotContent(current.snapshot, content)
        ? current.snapshot
        : (content as PlayerSnapshot),
      position,
      publishedAt: at,
    }));
    // The ticker owns the frame-rate interpolation; the store only hands it
    // the anchor every authoritative snapshot carries.
    positionTicker.setAnchor({
      playing: snapshot.state === "playing",
      position,
      duration: snapshot.duration,
      at,
    });
  }

  getQueue(): UiQueueProjection {
    return this.state.getSnapshot().queue;
  }

  /** Publish a queue projection received from the Desktop.
   *
   * The projection is whole and change-driven: it arrives when the queue
   * revision moved. A projection that is not newer than the one already
   * applied is stale (a `player_sync` reply can arrive after the event it
   * duplicates) and is ignored. */
  publishQueue(projection: UiQueueProjection): void {
    this.state.update((current) => {
      if (projection.revision <= current.queue.revision) return current;
      return { ...current, queue: projection };
    });
  }

  getEffects(): EffectsSnapshotDto | null {
    return this.state.getSnapshot().effects;
  }

  /** Capture order protects metadata too; revisions/epochs support older desktops. */
  publishEffects(effects: EffectsSnapshotDto): void {
    this.state.update((current) => {
      const previousEffects = current.effects;
      const previous = previousEffects?.runtime;
      const incoming = effects.runtime;
      if (
        previousEffects?.snapshotSequence !== undefined &&
        effects.snapshotSequence !== undefined &&
        effects.snapshotSequence <= previousEffects.snapshotSequence
      )
        return current;
      if (
        previous &&
        (incoming.revision < previous.revision ||
          (incoming.revision === previous.revision &&
            incoming.playbackEpoch < previous.playbackEpoch))
      )
        return current;
      // A command/query can finish after its application event. Accepted/Pending
      // retains terminal audio facts for the same request, but its later saved
      // metadata and persistence receipt must still reach the panel.
      if (
        previous &&
        incoming.revision === previous.revision &&
        incoming.playbackEpoch === previous.playbackEpoch &&
        incoming.applied === "pending" &&
        previous.applied !== "pending"
      ) {
        if (
          previousEffects?.snapshotSequence === undefined ||
          effects.snapshotSequence === undefined
        )
          return current;
        return {
          ...current,
          effects: {
            ...effects,
            runtime: { ...previous, persistenceStatus: incoming.persistenceStatus },
            responsePoints: previousEffects.responsePoints,
            referenceResponse: previousEffects.referenceResponse,
            safePreampDb: previousEffects.safePreampDb,
            editableBands: previousEffects.editableBands,
            responseRate: previousEffects.responseRate,
          },
        };
      }
      return { ...current, effects };
    });
  }

  /** When the current snapshot arrived (for position interpolation). */
  publishedAt(): number {
    return this.state.getSnapshot().publishedAt;
  }

  /** Set an optimistic pending action. It is cleared by the next snapshot
   *  publish — the snapshot is always the authority. */
  setPending(pending: PlayerUiState["pending"]): void {
    this.updateUi((ui) => ({ ...ui, pending }));
  }

  setQueueOpen(open: boolean): void {
    this.updateUi((ui) => ({ ...ui, queueOpen: open, effectsOpen: open ? false : ui.effectsOpen }));
  }

  setEffectsOpen(open: boolean): void {
    this.updateUi((ui) => ({ ...ui, effectsOpen: open, queueOpen: open ? false : ui.queueOpen }));
  }

  setEffectsTab(effectsTab: PlayerUiState["effectsTab"]): void {
    this.updateUi((ui) => ({ ...ui, effectsTab }));
  }

  /** Open or close the immersive player (task 11.3). Closing it also drops
   *  歌词专注阅读, which is a state of that surface and would otherwise linger
   *  and silently re-apply the next time the player opens. */
  setImmersiveOpen(open: boolean): void {
    this.updateUi((ui) => ({ ...ui, immersiveOpen: open, focusOpen: open ? ui.focusOpen : false }));
  }

  /** Open or close the lyrics focus mode (task 11.6). */
  setFocusOpen(open: boolean): void {
    this.updateUi((ui) => ({ ...ui, focusOpen: open }));
  }

  subscribe(listener: () => void): () => void {
    return this.state.subscribe(listener);
  }

  stateForRender(): ExternalStore<PlayerStoreState> {
    return this.state;
  }

  private updateUi(updater: (ui: PlayerUiState) => PlayerUiState): void {
    this.state.update((current) => ({ ...current, ui: updater(current.ui) }));
  }
}

/** The single shared player store instance. */
export const playerStore = new PlayerStore();

/** A hook that renders from the player snapshot (external store).
 *
 * The snapshot has no position: the position travels on the shared ticker at
 * frame rate, so a 10 Hz publish that only advances the position leaves this
 * hook's value — and therefore every subscriber's render — untouched. */
export function usePlayerSnapshot(): PlayerSnapshot {
  // Subscribe to the combined snapshot+ui so any change re-renders; the hook
  // returns only the authoritative snapshot.
  return useExternalStore(playerStore.stateForRender(), (state) => state.snapshot);
}

/** The authoritative playback position, updated at the publish rate (10 Hz).
 *
 * This is the *anchor*, not a frame-rate estimate: the shared ticker
 * interpolates it between publishes for the surfaces that need frame rate
 * (the progress fill, the lyric line). The interactive progress control uses
 * this one, so its value and its accessibility text follow the publish rate
 * instead of every frame (design §2.1). */
export function usePlayerPosition(): number | null {
  return useExternalStore(playerStore.stateForRender(), (state) => state.position);
}

/** A hook for the UI-only player state (queue panel open, pending action). */
export function usePlayerUi(): PlayerUiState {
  return useExternalStore(playerStore.stateForRender(), (state) => state.ui);
}

export function useAudioEffects(): EffectsSnapshotDto | null {
  return useExternalStore(playerStore.stateForRender(), (state) => state.effects);
}

/** A hook for the queue projection (external store).
 *
 * The queue is published as a whole and only when it changed, so the array
 * identity stays stable while the position stream runs. */
export function usePlayerQueue(): UiQueueProjection {
  return useExternalStore(playerStore.stateForRender(), (state) => state.queue);
}

/**
 * Subscribe to the desktop player streams and feed `playerStore`.
 * Called once at app bootstrap; returns the de-registration handle. The Rust
 * runtime maps the authoritative `PlayerSnapshot` + coordinator queue into the
 * UI shape, so the store never fabricates a final value.
 *
 * The three streams are subscribed in a fixed order: the queue projection and
 * the effects snapshot are change-driven, so they must be in place before the
 * first position frame arrives — otherwise the panel would render an empty
 * queue until the next queue change. `player_sync` then asks the desktop for
 * the current queue and effects once, because a listener that attaches late
 * would otherwise miss the state that is already current.
 */
export async function startPlayerEvents(): Promise<UnlistenFn> {
  const listeners: UnlistenFn[] = [];
  const stop = () => {
    for (const unlisten of listeners.splice(0)) unlisten();
  };

  try {
    listeners.push(
      await subscribe<UiQueueProjection>(PLAYER_QUEUE_EVENT, (projection) => {
        playerStore.publishQueue(projection);
      }),
    );
    listeners.push(
      await subscribe<EffectsSnapshotDto>(PLAYER_EFFECTS_EVENT, (effects) => {
        playerStore.publishEffects(effects);
      }),
    );
    listeners.push(
      await subscribePlaybackSnapshots((snapshot) => {
        playerStore.publish(snapshot);
      }),
    );
    fireAndForget("player_sync");
    return stop;
  } catch (error) {
    stop();
    throw error;
  }
}
