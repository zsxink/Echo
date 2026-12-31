/**
 * Artist and album directory for the local library.
 *
 * Core owns grouping and stable identities; this component only retains the
 * current directory/detail request so a late result cannot replace a newer
 * view, search, or active-root selection.
 *
 * The opened artist/album song list reuses the 全部歌曲 `SongList` table (same
 * columns, windowing, bulk-selection mode, per-row ⋯ menu and batch menus), so
 * every capability of the library view — 加入歌单 / 下一首播放 / 加入播放队列 /
 * 收藏 / 删除 — behaves identically here.
 */

import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { bridge } from "../../bridge";
import { Icon } from "../../app/Icon";
import { useWorkspaceSearch } from "../../app/workspaceSearch";
import { notify } from "../../app/toast";
import { usePlayerSnapshot } from "../../player/playerStore";
import type { CatalogCollectionView, SongView } from "../../ipc/ipc-types.generated";
import { CollectionCard } from "./CollectionCard";
import { invalidateLibraryCounts } from "./libraryCounts";
import { subscribeLibraryInvalidations } from "./libraryInvalidation";
import { patchSongList, subscribeSongUpdates } from "./songUpdates";
import { SongList } from "./SongList";
import { SongMenu } from "./SongMenu";
import type { MenuAnchor } from "./SongMenu";
import { BatchSongMenu, SelectionModeButton } from "./BatchSongActions";
import { useSongMenuAnchor } from "./menuAnchor";
import { useBatchSongActions } from "./useBatchSongActions";
import { setSongFavorite } from "./favoriteMutation";
import { useSongSelection } from "./useSongSelection";
import { ConfirmationDialog } from "./ConfirmationDialog";
import { AddToPlaylistDialog } from "../playlists";
import { SortMenu } from "./SortMenu";
import { directorySortOptions, type DirectorySortField } from "./types";
import { useStoredDirectorySort } from "./sortPreferences";
import { useLocateSong } from "./useLocateSong";
import { LocateButton } from "./LocateButton";
import type { CollectionTarget } from "../../app/useAppShell";

export interface CollectionDirectoryProps {
  readonly kind: "artist" | "album";
  readonly root: string;
  /** Defaults to false; the shell passes the active root's real state. */
  readonly readOnly?: boolean;
  /** A mutation the sidebar also reflects (playlist membership, deletions). */
  readonly onLibraryChanged?: () => void;
  /** A one-shot jump requested by a song/detail/player link. */
  readonly target?: CollectionTarget | null;
  /** Called once the target was applied — opened, or reported as missing. */
  readonly onTargetConsumed?: () => void;
  /** Restores the view that initiated the link jump. */
  readonly onReturnToSource?: () => void;
  /** Accessible name for the back entry when returning to the source view. */
  readonly returnLabel?: string;
  readonly importAction?: ReactNode;
  readonly onImport?: () => void;
  readonly onTitleChange?: (title: string | null) => void;
}

export function CollectionDirectory({
  kind,
  root,
  readOnly = false,
  onLibraryChanged,
  target = null,
  onTargetConsumed,
  onReturnToSource,
  returnLabel,
  importAction,
  onImport,
  onTitleChange,
}: CollectionDirectoryProps) {
  const { value: search, setValue: setSearch } = useWorkspaceSearch();
  const [entries, setEntries] = useState<readonly CatalogCollectionView[]>([]);
  const [selected, setSelected] = useState<CatalogCollectionView | null>(null);
  // Whether the open detail came from a link jump (back returns to the source
  // view) rather than from a directory card (back returns to the directory).
  const [openedFromTarget, setOpenedFromTarget] = useState(false);
  const [songs, setSongs] = useState<readonly SongView[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [refreshEpoch, setRefreshEpoch] = useState(0);
  // Directory and detail queries are independent resources: each keeps its own
  // generation counter so that a late response of one can never invalidate the
  // other. Sharing a single counter is how 歌手 → 专辑 (and back) ended up on an
  // empty directory: switching while a collection was open made the *detail*
  // effect bump the shared counter with the previous `kind`, so the directory
  // response — the one that actually carries the new view — was discarded as
  // stale and the grid stayed empty under the new chrome.
  const directoryRequest = useRef(0);
  const detailRequest = useRef(0);
  // The directory response is the only authoritative entry set, so the target
  // is matched inside its success callback. The ref keeps that callback from
  // depending on the target object's identity.
  const targetRef = useRef<CollectionTarget | null>(target);
  targetRef.current = target;
  // The consumer callback is invoked from the directory response, not during
  // render; keeping it in a ref means an inline callback cannot re-trigger the
  // directory request on every render.
  const onTargetConsumedRef = useRef(onTargetConsumed);
  onTargetConsumedRef.current = onTargetConsumed;
  const title = kind === "artist" ? "歌手" : "专辑";
  const [sort, setSort] = useStoredDirectorySort(kind);
  const sortOptions = directorySortOptions(kind);
  const orderedEntries = useMemo(() => {
    const compareText = (left: string, right: string) => (left < right ? -1 : left > right ? 1 : 0);
    const nameKey = (entry: CatalogCollectionView) =>
      kind === "artist" ? entry.artistKey : (entry.albumKey ?? "");
    const compareName = (left: CatalogCollectionView, right: CatalogCollectionView) =>
      compareText(nameKey(left), nameKey(right));
    const compareByField: Record<
      DirectorySortField,
      (left: CatalogCollectionView, right: CatalogCollectionView) => number
    > = {
      name: compareName,
      songCount: (left, right) => left.songCount - right.songCount,
    };
    const compare = compareByField[sort.field];
    return [...entries].sort((left, right) => {
      const primary = compare(left, right);
      const directed = sort.direction === "asc" ? primary : -primary;
      if (directed !== 0) return directed;
      const byName = compareName(left, right);
      if (byName !== 0) return byName;
      return compareText(
        `${left.artistKey}:${left.albumKey ?? ""}`,
        `${right.artistKey}:${right.albumKey ?? ""}`,
      );
    });
  }, [entries, kind, sort.direction, sort.field]);
  const selectionKey = useMemo(
    () => [kind, root, selected?.artistKey ?? "", selected?.albumKey ?? "", search].join("|"),
    [kind, root, search, selected],
  );
  const selection = useSongSelection(selectionKey);
  const allSongsSelected =
    songs.length > 0 && songs.every((song) => selection.selectedIds.has(song.id));
  const selectedSongs = useMemo(
    () => songs.filter((song) => selection.selectedIds.has(song.id)),
    [songs, selection.selectedIds],
  );
  const snapshot = usePlayerSnapshot();
  const { locateSongId, onLocate, onLocateSettled } = useLocateSong();

  // The single-song menu's anchor and trigger attribution are shared with the
  // library workspace and the playlist view (issue #33).
  const { menuFor, trigger: menuTrigger, setMenuFor } = useSongMenuAnchor();
  const [addToPlaylistFor, setAddToPlaylistFor] = useState<readonly SongView[] | null>(null);

  const refreshSongs = useCallback(() => setRefreshEpoch((epoch) => epoch + 1), []);

  // The bulk-mode state machine (enter/leave multi-select, the batch menu and
  // every batch write) is shared with the library workspace and the playlist
  // view.
  const batch = useBatchSongActions({
    root,
    selectedSongs,
    selection,
    refresh: refreshSongs,
    onAddToPlaylist: setAddToPlaylistFor,
  });
  const {
    selectionMode,
    toggleSelectionMode,
    exitSelectionMode,
    batchMenuFor,
    batchMenuSongs,
    batchDeleteFor,
    batchBusy,
    openBatchMenu,
    confirmBatchDelete,
    batchHandlers,
  } = batch;

  useEffect(() => {
    setSelected(null);
    setOpenedFromTarget(false);
    // The directory entries must go with them: this instance survives a
    // 歌手 ↔ 专辑 switch (same tree position in App), so leftover artist
    // cards would otherwise paint under album chrome until the refetch lands
    // — or forever, if the refetch fails. The search term belongs to the
    // directory being left; the request counters below drop its one transient
    // carry-over request.
    setSearch("");
    setEntries([]);
    setSongs([]);
    exitSelectionMode();
  }, [exitSelectionMode, kind, root, setSearch]);

  useEffect(() => {
    if (!target || target.kind !== kind) return;
    // The target group must be looked up in an unfiltered, fresh directory:
    // a leftover search term would filter the very entry we were asked to open,
    // and a directory fetched before the jump may predate a rescan.
    setSearch("");
    setSelected(null);
    setOpenedFromTarget(false);
    setRefreshEpoch((epoch) => epoch + 1);
  }, [target, kind, setSearch]);

  useEffect(() => {
    // Opening another artist/album must not inherit the previous directory's
    // bulk mode or selection.
    exitSelectionMode();
  }, [exitSelectionMode, selected]);

  useEffect(() => {
    const id = ++directoryRequest.current;
    setLoading(true);
    setError(null);
    void bridge
      .call("catalog_collections", { kind, search })
      .then((result) => {
        if (directoryRequest.current !== id) return;
        setEntries(result);
        const pending = targetRef.current;
        if (!pending || pending.kind !== kind) return;
        const entry = result.find((candidate) =>
          pending.kind === "artist"
            ? candidate.artistKey === pending.artistKey
            : candidate.albumKey === pending.albumKey,
        );
        if (entry) {
          setSelected(entry);
          setOpenedFromTarget(true);
        } else {
          // The group disappeared (usually a rescan). Keep the directory
          // usable and say so once; consuming the target stops later refreshes
          // from repeating the notice.
          notify("未找到该歌手/专辑，可能已被移除");
        }
        onTargetConsumedRef.current?.();
      })
      .catch(() => {
        // Task 10.7: a failed refetch keeps the content already on screen and
        // surfaces the error rather than wiping the view. The stale-view case
        // (this `entries` list belonging to a *different* kind/root) is already
        // handled where the identity changes, not here. The jump target stays
        // pending so a retry can still apply it.
        if (directoryRequest.current === id) setError("加载目录失败，请重试");
      })
      .finally(() => {
        if (directoryRequest.current === id) setLoading(false);
      });
  }, [kind, root, search, refreshEpoch]);

  useEffect(() => {
    // A selection belonging to the previous kind is already on its way out
    // (the identity effect above clears it) — querying the new kind with the
    // old collection's keys would only ask for something that does not exist.
    if (!selected || selected.kind !== kind) return;
    const id = ++detailRequest.current;
    setLoading(true);
    setError(null);
    void bridge
      .call("catalog_collection_songs", {
        kind,
        artistKey: selected.artistKey,
        albumKey: selected.albumKey ?? null,
        search,
      })
      .then((result) => {
        if (detailRequest.current === id) setSongs(result);
      })
      .catch(() => {
        if (detailRequest.current === id) setError("加载歌曲失败，请重试");
      })
      .finally(() => {
        if (detailRequest.current === id) setLoading(false);
      });
  }, [kind, root, search, selected, refreshEpoch]);

  useEffect(() => subscribeLibraryInvalidations(() => setRefreshEpoch((epoch) => epoch + 1)), []);

  // Adopt song updates published by any surface (the player bar, a playlist,
  // another view) so a favorite toggle made elsewhere is reflected in the
  // loaded rows at once — the broadcast carries the committed view.
  useEffect(
    () =>
      subscribeSongUpdates((updated) => {
        setSongs((current) => patchSongList(current, updated));
      }),
    [],
  );

  const play = useCallback(
    (song: SongView) => {
      const collectionView = kind === "artist" ? "artist" : "album";
      bridge.fireAndForget("play_library_context", {
        view: collectionView,
        query: search,
        sort: "addedAt:desc",
        selectedSong: song.id,
        artistKey: selected?.artistKey,
        albumKey: selected?.albumKey,
      });
    },
    [kind, search, selected],
  );

  const onPlayNext = useCallback((song: SongView) => {
    bridge.fireAndForget("queue_command", { command: "playNext", songId: song.id });
  }, []);

  const onEnqueue = useCallback((song: SongView) => {
    void bridge
      .call("queue_command", { command: "enqueue", songId: song.id })
      .then(() => notify(`已将 ${song.title ?? "歌曲"} 加入播放队列`))
      .catch(() => notify({ message: "加入播放队列失败，请重试", error: true }));
  }, []);

  const onFavorite = useCallback(
    (song: SongView, favorite: boolean) => {
      void setSongFavorite(song, favorite, {
        root,
        onRecovered: () => setRefreshEpoch((epoch) => epoch + 1),
        onFailure: () => notify({ message: "收藏失败，请重试", error: true }),
      });
    },
    [root],
  );

  const detailTitle = selected ? selected.name : title;
  const detailSub = selected
    ? kind === "artist"
      ? `${selected.songCount} 首歌曲`
      : `${selected.artist} · ${selected.songCount} 首歌曲`
    : null;

  useEffect(() => {
    onTitleChange?.(detailTitle);
    return () => onTitleChange?.(null);
  }, [detailTitle, onTitleChange]);

  // The row callbacks are stable: the rows are memoized, so a fresh closure
  // per render would give every visible row a new identity and re-render it
  // (design §2.5).
  // `toggle` is bound to the selection scope, not to the selection object:
  // the object is rebuilt whenever the selection changes, the function is not.
  const { toggle: toggleSelection } = selection;
  const onToggleSelection = useCallback(
    (song: SongView) => toggleSelection(song.id),
    [toggleSelection],
  );
  const onContextMenu = useCallback(
    (song: SongView, anchor: MenuAnchor) => {
      if (selectionMode) openBatchMenu(song, anchor);
      else setMenuFor({ song, anchor }, { songId: song.id, control: false });
    },
    [openBatchMenu, selectionMode, setMenuFor],
  );
  const onOpenMenu = useCallback(
    (song: SongView, anchor: MenuAnchor) => {
      if (selectionMode) openBatchMenu(song, anchor);
      else setMenuFor({ song, anchor }, { songId: song.id, control: true });
    },
    [openBatchMenu, selectionMode, setMenuFor],
  );

  return (
    <>
      <main className="content" data-testid={`${kind}-directory`}>
        <div className="library-view">
          <div className="library-head">
            <div className="list-context">
              {selected ? (
                <button
                  className="collection-back is-visible"
                  type="button"
                  aria-label={openedFromTarget && returnLabel ? returnLabel : `返回${title}`}
                  onClick={() => {
                    setSelected(null);
                    setOpenedFromTarget(false);
                    if (openedFromTarget && onReturnToSource) onReturnToSource();
                  }}
                >
                  <Icon name="chevronLeft" />
                  <span>返回</span>
                </button>
              ) : null}
              <div>
                <h1>{detailTitle}</h1>
                {detailSub ? (
                  <span className="library-total">{detailSub}</span>
                ) : entries.length > 0 ? (
                  <span className="library-total">
                    {orderedEntries.length} {kind === "artist" ? "位歌手" : "张专辑"}
                  </span>
                ) : null}
              </div>
            </div>
            {selected ? (
              <div className="library-tools">
                <LocateButton onClick={onLocate} />
                <SelectionModeButton active={selectionMode} onToggle={toggleSelectionMode} />
                {importAction}
              </div>
            ) : (
              <div className="library-tools">
                <SortMenu sort={sort} options={sortOptions} onChange={setSort} />
                {importAction}
              </div>
            )}
          </div>

          {selected ? (
            <SongList
              songs={songs}
              search={search}
              loading={loading}
              // The directory query returns the whole collection at once —
              // there is no keyset pagination to continue.
              isLast
              readOnly={readOnly}
              currentSongId={snapshot.currentSongId}
              playing={snapshot.state === "playing"}
              locateSongId={locateSongId}
              onLocateSettled={onLocateSettled}
              selectionMode={selectionMode}
              selectedIds={selection.selectedIds}
              allLoadedSelected={allSongsSelected}
              onToggleSelection={onToggleSelection}
              onToggleSelectAll={() => selection.toggleAllLoaded(songs.map((song) => song.id))}
              onContextMenu={onContextMenu}
              error={error}
              onRetry={refreshSongs}
              onLoadMore={() => {}}
              onClearSearch={() => setSearch("")}
              onImport={onImport}
              onPlay={play}
              onFavorite={onFavorite}
              onPlayNext={onPlayNext}
              onOpenMenu={onOpenMenu}
            />
          ) : (
            <section className="collection-directory" aria-busy={loading}>
              {loading && entries.length === 0 ? (
                <div className="list-status" role="status" data-testid="collection-loading">
                  <h2>正在载入…</h2>
                </div>
              ) : null}
              {!loading && error && entries.length === 0 ? (
                <div className="collection-error" role="alert">
                  <p>{error}</p>
                  <button type="button" className="btn" onClick={refreshSongs}>
                    重试
                  </button>
                </div>
              ) : null}
              {entries.length > 0 ? (
                <>
                  {error ? (
                    <div className="list-banner is-error" role="alert">
                      <span>{error}</span>
                      <button type="button" className="btn" onClick={refreshSongs}>
                        重试
                      </button>
                    </div>
                  ) : null}
                  <div className="collection-grid">
                    {orderedEntries.map((entry) => (
                      <CollectionCard
                        key={`${entry.artistKey}:${entry.albumKey ?? ""}`}
                        entry={entry}
                        kind={kind}
                        onOpen={(next) => {
                          setOpenedFromTarget(false);
                          setSelected(next);
                        }}
                      />
                    ))}
                  </div>
                </>
              ) : null}
              {!loading && !error && entries.length === 0 ? (
                <div className="collection-empty show" role="status">
                  <h2>{search.trim() ? "没有找到匹配的内容" : `暂无${title}`}</h2>
                  <p>{search.trim() ? "试试其他关键词。" : `导入音乐后将在这里按${title}整理。`}</p>
                  {search.trim() ? (
                    <button type="button" className="btn btn-primary" onClick={() => setSearch("")}>
                      清除搜索
                    </button>
                  ) : readOnly ? (
                    <p className="setting-help">当前音乐库为只读状态</p>
                  ) : onImport ? (
                    <button type="button" className="btn btn-primary" onClick={onImport}>
                      导入歌曲
                    </button>
                  ) : null}
                </div>
              ) : null}
            </section>
          )}
        </div>
      </main>

      {menuFor ? (
        <SongMenu
          song={menuFor.song}
          root={root}
          readOnly={readOnly}
          anchor={menuFor.anchor}
          triggerRef={menuTrigger.triggerRef}
          onClose={() => setMenuFor(null)}
          onPlay={() => {
            play(menuFor.song);
            setMenuFor(null);
          }}
          onPlayNext={() => {
            onPlayNext(menuFor.song);
            setMenuFor(null);
          }}
          onEnqueue={() => {
            onEnqueue(menuFor.song);
            setMenuFor(null);
          }}
          onFavorite={(favorite) => {
            onFavorite(menuFor.song, favorite);
            setMenuFor(null);
          }}
          onAddToPlaylist={() => {
            setAddToPlaylistFor([menuFor.song]);
            setMenuFor(null);
          }}
          onRefresh={refreshSongs}
        />
      ) : null}

      {selectionMode && batchMenuFor && batchMenuSongs.length > 0 ? (
        <BatchSongMenu
          anchor={batchMenuFor.anchor}
          songs={batchMenuSongs}
          readOnly={readOnly || batchBusy}
          inPlaylist={false}
          handlers={batchHandlers}
          triggerRef={batch.batchMenuTriggerRef}
          onClose={batch.closeBatchMenu}
        />
      ) : null}

      {addToPlaylistFor ? (
        <AddToPlaylistDialog
          songIds={addToPlaylistFor.map((song) => song.id)}
          songs={addToPlaylistFor}
          songTitle={addToPlaylistFor.length === 1 ? addToPlaylistFor[0]?.title : undefined}
          root={root}
          readOnly={readOnly || batchBusy}
          onClose={() => setAddToPlaylistFor(null)}
          onDone={() => {
            refreshSongs();
            invalidateLibraryCounts();
            onLibraryChanged?.();
            exitSelectionMode();
          }}
        />
      ) : null}

      {batchDeleteFor ? (
        <ConfirmationDialog
          title={`删除已选 ${batchDeleteFor.length} 首歌曲？`}
          description="可删除歌曲会移至回收站；不可删除项会在结果中明确列出。整批成功项可在 10 秒内撤回。"
          confirmLabel="批量移至回收站"
          onConfirm={() => void confirmBatchDelete()}
          onCancel={batch.cancelBatchDelete}
        />
      ) : null}
    </>
  );
}
