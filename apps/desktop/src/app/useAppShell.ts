/**
 * App shell data + interaction orchestration (task 6.6).
 *
 * The shell's single job is to compose the routed view, the sidebar/workspace
 * and the floating layers. All of the state it used to hold inline — theme,
 * library status, the active view/playlist, the playlist list, the count-sync
 * subscription, the global hotkeys and the single Escape-stack `Sidebar` layer
 * with its focus trap — is the "多个 hook 编排" the brief calls out. Pulling it
 * here keeps `App.tsx` to the layout alone and makes the wiring independently
 * readable/testable (CODE_STANDARDS §6).
 */

import { useCallback, useEffect, useRef, useState, type RefObject } from "react";

import { bridge } from "../bridge";
import { refreshCovers } from "./coverArt";
import { useLibraryPlaylists } from "../features/playlists/useLibraryPlaylists";
import { useLibraryStatus } from "../features/workspace/useLibraryStatus";
import type { LibraryViewKind } from "../features/library/types";
import { setLibraryCounts, useLibraryCountSync } from "../features/library/libraryCounts";
import {
  invalidateLibrary,
  setLibraryRootId,
  setSyncBatchCoverRefresh,
} from "../features/library/libraryInvalidation";
import { lanSyncAdapter } from "../features/sync/lanSyncAdapter";
import { compareSyncStatus } from "../features/sync/syncStatusOrder";
import type { SyncStatus } from "../ipc/ipc-types.generated";
import { useTheme } from "../features/settings/useTheme";
import { useGlobalPlayerHotkeys } from "../player/useGlobalPlayerHotkeys";
import { OverlayTier, useFocusTrap, useOverlay } from "./overlays";
import { type ShellNav } from "./shell";

type LibraryStatus = ReturnType<typeof useLibraryStatus>;
type PlaylistList = ReturnType<typeof useLibraryPlaylists>["playlists"];

/**
 * A one-shot request to switch to an artist/album directory and open one
 * group. The key is Core's stable grouping identity — the shell only carries
 * it, never derives it from a display label.
 */
export type CollectionTarget =
  | { readonly kind: "artist"; readonly artistKey: string }
  | { readonly kind: "album"; readonly albumKey: string };

/** Where a link-initiated directory jump came from, for the detail's back entry. */
export interface CollectionSource {
  readonly view: LibraryViewKind;
  readonly playlistId: string | null;
}

export interface AppShell {
  readonly theme: string;
  readonly status: LibraryStatus;
  readonly libraryView: LibraryViewKind;
  readonly activePlaylistId: string | null;
  readonly playlists: PlaylistList;
  readonly reloadPlaylists: () => void;
  readonly selectView: (view: LibraryViewKind, playlistId?: string | null) => void;
  readonly collectionTarget: CollectionTarget | null;
  readonly collectionSource: CollectionSource | null;
  readonly openCollection: (target: CollectionTarget) => void;
  readonly consumeCollectionTarget: () => void;
  readonly returnToSource: () => void;
  readonly nav: ShellNav;
  readonly sidebarRef: RefObject<HTMLElement>;
  readonly sidebarOpen: boolean;
  readonly closeSidebar: () => void;
  readonly playlistNameOpen: boolean;
  readonly setPlaylistNameOpen: (open: boolean) => void;
  readonly settingsOpen: boolean;
  readonly setSettingsOpen: (open: boolean) => void;
}

export function useAppShell(): AppShell {
  const { theme } = useTheme();
  const status = useLibraryStatus();
  const [libraryView, setLibraryView] = useState<LibraryViewKind>("all");
  const [activePlaylistId, setActivePlaylistId] = useState<string | null>(null);
  const [collectionTarget, setCollectionTarget] = useState<CollectionTarget | null>(null);
  const [collectionSource, setCollectionSource] = useState<CollectionSource | null>(null);
  // `openCollection` must read the view that is current *now* without being
  // re-created on every render (the provider value stays stable), and it must
  // know whether a target is already pending to preserve the first source.
  const libraryViewRef = useRef(libraryView);
  libraryViewRef.current = libraryView;
  const activePlaylistIdRef = useRef(activePlaylistId);
  activePlaylistIdRef.current = activePlaylistId;
  const collectionTargetRef = useRef<CollectionTarget | null>(null);
  const [playlistNameOpen, setPlaylistNameOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  // Narrow-screen sidebar toggle (task 12.3): the sidebar collapses behind the
  // topbar button; while open a scrim covers the workspace.
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const sidebarRef = useRef<HTMLElement>(null);
  const { playlists, reload: reloadPlaylists } = useLibraryPlaylists(
    status.configured,
    status.activeRoot,
  );

  // 音乐库导航计数 (tasks.md 4.2): fetched up front and re-fetched whenever
  // anything could have changed a total, so "喜欢的音乐" shows its size before
  // the user ever opens it.
  useLibraryCountSync(status.configured && !status.unavailable, status.activeRoot);
  useSyncCatalogRefresh();

  // Global playback shortcuts (Space toggle, arrows step/volume, M mute,
  // ,/. prev/next) — task 11.8. Ignored while focus is in an input/overlay.
  useGlobalPlayerHotkeys();

  const selectView = useCallback((view: LibraryViewKind, playlistId?: string | null) => {
    setLibraryView(view);
    setActivePlaylistId(playlistId ?? null);
    // Leaving the current view invalidates any pending jump: a target that was
    // never consumed must not open a stale group later, and a source without
    // its jump is meaningless.
    collectionTargetRef.current = null;
    setCollectionTarget(null);
    setCollectionSource(null);
    // Selecting a view closes the narrow-screen sidebar (task 12.3).
    setSidebarOpen(false);
  }, []);

  const openCollection = useCallback((target: CollectionTarget) => {
    // Rapid clicks replace the pending target but keep the *first* source:
    // that is still where the user was before the jump chain started.
    if (collectionTargetRef.current === null) {
      setCollectionSource({
        view: libraryViewRef.current,
        playlistId: activePlaylistIdRef.current,
      });
    }
    collectionTargetRef.current = target;
    setCollectionTarget(target);
    setLibraryView(target.kind === "artist" ? "artists" : "albums");
    setActivePlaylistId(null);
    setSidebarOpen(false);
  }, []);

  const consumeCollectionTarget = useCallback(() => {
    collectionTargetRef.current = null;
    setCollectionTarget(null);
  }, []);

  const returnToSource = useCallback(() => {
    if (!collectionSource) return;
    selectView(collectionSource.view, collectionSource.playlistId);
  }, [collectionSource, selectView]);

  // The macOS application menu mirrors the active view as its 视图 check state
  // (issue #73). Reporting on every change — the first render included — keeps
  // the menu in sync without any shell-side view state. No-ops elsewhere.
  useEffect(() => {
    bridge.fireAndForget("report_library_view", { view: libraryView });
  }, [libraryView]);

  // The open narrow-screen sidebar is the `Sidebar`-tier layer: it closes last
  // on the single Escape stack, and focus returns to the topbar button.
  useOverlay({
    tier: OverlayTier.Sidebar,
    onClose: () => setSidebarOpen(false),
    containerRef: sidebarRef,
    enabled: sidebarOpen,
  });
  useFocusTrap(sidebarRef, sidebarOpen);

  useEffect(() => {
    document.body.classList.toggle("sidebar-open", sidebarOpen);
    return () => document.body.classList.remove("sidebar-open");
  }, [sidebarOpen]);

  const nav: ShellNav = {
    sidebarOpen,
    onToggleSidebar: () => setSidebarOpen((open) => !open),
  };

  return {
    theme,
    status,
    libraryView,
    activePlaylistId,
    playlists,
    reloadPlaylists,
    selectView,
    collectionTarget,
    collectionSource,
    openCollection,
    consumeCollectionTarget,
    returnToSource,
    nav,
    sidebarRef,
    sidebarOpen,
    closeSidebar: () => setSidebarOpen(false),
    playlistNameOpen,
    setPlaylistNameOpen,
    settingsOpen,
    setSettingsOpen,
  };
}

/** Refresh UI projections after native sync has applied and indexed a cycle. */
function useSyncCatalogRefresh(): void {
  useEffect(() => {
    let disposed = false;
    let latest: SyncStatus | null = null;
    let activeRoot: string | null = null;
    let countRevision = 0;

    const refreshAfterSync = () => {
      const revision = ++countRevision;
      // Counts, songs and playlists are independent projections: a slow or
      // failed count must never hold up catalog invalidation.
      invalidateLibrary();
      refreshCovers();
      void bridge
        .call("library_counts")
        .then((counts) => {
          if (disposed || revision !== countRevision) return;
          setLibraryCounts({
            all: counts.all,
            favorites: counts.favorites,
            recent: counts.recent,
            artists: counts.artists,
            albums: counts.albums,
          });
        })
        .catch(() => {
          // Sync status remains authoritative; library views can retry through
          // their normal invalidation and rescan paths.
        });
    };

    const onSyncStatus = (next: SyncStatus) => {
      if (disposed || compareSyncStatus(latest, next) !== "advanced") return;
      latest = next;
      if (activeRoot !== (next.localRoot ?? null)) {
        activeRoot = next.localRoot ?? null;
        // Drop queued batches before publishing the new root identity.
        setLibraryRootId(activeRoot);
        setSyncBatchCoverRefresh(refreshCovers);
        countRevision += 1;
      }
      if (next.catalogChanged && (next.state === "connected" || next.state === "hosting")) {
        refreshAfterSync();
      }
    };

    setSyncBatchCoverRefresh(refreshCovers);
    const stop = lanSyncAdapter.subscribeStatus(onSyncStatus);
    // Catch up if a cycle completed before this view subscribed.
    void lanSyncAdapter
      .status()
      .then(onSyncStatus)
      .catch(() => undefined);

    return () => {
      disposed = true;
      countRevision += 1;
      setSyncBatchCoverRefresh(null);
      setLibraryRootId(null);
      stop();
    };
  }, []);
}
