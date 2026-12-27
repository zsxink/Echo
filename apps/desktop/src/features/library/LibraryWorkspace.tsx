/**
 * Library workspace: 工作区顶栏 + 音乐库工具栏 + 歌曲列表 (task 10.4 / 10.5 / 10.6).
 *
 * Reproduces the prototype's `.workspace` (topbar → content → library-view):
 *   topbar      面包屑 · 搜索 · 导入
 *   library-head 当前视图标题 + 计数 + 排序方式（图标按钮 + 排序菜单）
 *   table-wrap   歌曲表格（`.track-table`）
 *
 * It owns the search text, this view's persisted sort, selection, row/batch
 * action menus, and the import / add-to-playlist dialogs.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { bridge } from "../../bridge";
import { subscribeSearchFocus } from "../../app/searchFocus";
import { usePlayerSnapshot } from "../../player/playerStore";
import type { SongView } from "../../ipc/ipc-types.generated";
import { formatSongSort, type LibraryViewKind } from "./types";
import { invalidateLibraryCounts } from "./libraryCounts";
import { SongList } from "./SongList";
import { useSongs } from "./useSongs";
import { subscribeSongUpdates } from "./songUpdates";
import { SongMenu } from "./SongMenu";
import type { MenuAnchor } from "./SongMenu";
import { BatchSongMenu, SelectionModeButton } from "./BatchSongActions";
import { useSongMenuAnchor } from "./menuAnchor";
import { useBatchSongActions } from "./useBatchSongActions";
import { setSongFavorite } from "./favoriteMutation";
import { useSongSelection } from "./useSongSelection";
import { ConfirmationDialog } from "./ConfirmationDialog";
import { AddToPlaylistDialog } from "../playlists";
import { SongSortControl } from "./SongSortControl";
import { useStoredSongSort } from "./sortPreferences";
import { useLocateSong } from "./useLocateSong";
import { LocateButton } from "./LocateButton";
import { Icon } from "../../app/Icon";
import { notify } from "../../app/toast";
import { Topbar } from "../../app/shell";

interface LibraryWorkspaceProps {
  readonly view: LibraryViewKind;
  readonly title: string;
  readonly root: string;
  readonly readOnly: boolean;
  /** A mutation the sidebar also reflects (playlist membership, imports). */
  readonly onLibraryChanged?: () => void;
}

export function LibraryWorkspace({
  view,
  title,
  root,
  readOnly,
  onLibraryChanged,
}: LibraryWorkspaceProps) {
  const [search, setSearch] = useState("");
  // 视图 → 搜索（Cmd+F，issue #73）聚焦当前视图自己的搜索框：只有被路由的
  // 视图订阅生效，所以一次请求恰好聚焦一个输入。
  const searchInputRef = useRef<HTMLInputElement>(null);
  useEffect(() => subscribeSearchFocus(() => searchInputRef.current?.focus()), []);
  const [sort, setSort] = useStoredSongSort(view);
  // The menu is anchored to the `.song-more` control that opened it, as the
  // prototype does — never to a fixed corner. The shared controller owns the
  // anchor and the trigger attribution (fix-queue-trigger-toggle).
  const { menuFor, trigger: menuTrigger, setMenuFor } = useSongMenuAnchor();
  const [addToPlaylistFor, setAddToPlaylistFor] = useState<readonly SongView[] | null>(null);
  const snapshot = usePlayerSnapshot();
  const query = useMemo(
    () => ({
      view,
      search,
      sort,
      inFavorites: view === "favorites",
      root,
      readOnly,
    }),
    [view, search, sort, root, readOnly],
  );
  const { page, loading, error, loadMore, reset, retry, patchSong } = useSongs(query);
  const { locateSongId, onLocate, onLocateSettled } = useLocateSong();
  const refreshAfterSongMutation = useCallback(() => {
    reset();
    onLibraryChanged?.();
  }, [onLibraryChanged, reset]);
  const selectionKey = useMemo(
    () => [view, search.trim().toLowerCase(), sort.field, sort.direction, root].join("|"),
    [view, search, sort, root],
  );
  const selection = useSongSelection(selectionKey);
  const selectedSongs = useMemo(
    () => page.songs.filter((song) => selection.selectedIds.has(song.id)),
    [page.songs, selection.selectedIds],
  );
  const allLoadedSelected =
    page.songs.length > 0 && page.songs.every((song) => selection.selectedIds.has(song.id));

  // The bulk-mode state machine (enter/leave multi-select, the batch menu and
  // every batch write) is shared with the playlist and directory views.
  const batch = useBatchSongActions({
    root,
    selectedSongs,
    selection,
    refresh: reset,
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
    // Navigation between library views must not carry a prior view's bulk
    // mode, selection, or search term into the newly opened list — the query
    // belongs to the view being left, and `useSongs`' reqId drops the one
    // transient old-term request the switch itself issues.
    exitSelectionMode();
    setSearch("");
  }, [exitSelectionMode, view]);

  const onFavorite = useCallback(
    (song: SongView, favorite: boolean) => {
      void setSongFavorite(song, favorite, { root, onRecovered: reset, onFailure: reset });
    },
    [reset, root],
  );

  // Adopt song updates published by any surface (this view, the player bar, a
  // playlist) so a toggle made elsewhere is reflected in the loaded rows at
  // once — the broadcast carries the committed view, never an optimistic guess.
  useEffect(() => subscribeSongUpdates(patchSong), [patchSong]);

  const onPlay = useCallback(
    (song: SongView) => {
      // The desktop resolves every page of the declared active-root view. A
      // rendered page is never treated as the playback-context boundary.
      bridge.fireAndForget("play_library_context", {
        view: view as "all" | "recent" | "favorites",
        query: search,
        sort: formatSongSort(query.sort),
        selectedSong: song.id,
      });
    },
    [view, search, query.sort],
  );

  const onPlayNext = useCallback((song: SongView) => {
    // Insert the song right after the current one ("下一首播放", task 10.6).
    bridge.fireAndForget("queue_command", { command: "playNext", songId: song.id });
  }, []);

  const onEnqueue = useCallback((song: SongView) => {
    // Append the song to the end of the queue ("加入播放队列", task 10.6).
    void bridge
      .call("queue_command", { command: "enqueue", songId: song.id })
      .then(() => notify(`已将 ${song.title ?? "歌曲"} 加入播放队列`))
      .catch(() => notify({ message: "加入播放队列失败，请重试", error: true }));
  }, []);

  // 最近添加 is intentionally a fixed chronological view. 全部歌曲 and 喜欢的
  // 音乐 each own a saved menu selection rather than sharing one global sort.
  const showSort = view !== "recent";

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
    (song: SongView, anchor: MenuAnchor) =>
      setMenuFor({ song, anchor }, { songId: song.id, control: true }),
    [setMenuFor],
  );

  return (
    <>
      <Topbar title={title}>
        <label className="search" data-testid="search-field">
          <Icon name="search" />
          <input
            ref={searchInputRef}
            type="search"
            placeholder="搜索歌曲、艺人或专辑"
            aria-label="搜索歌曲"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
            data-testid="search-input"
          />
        </label>
      </Topbar>

      <main className="content" data-testid="library-workspace">
        <div className="library-view">
          <div className="library-head">
            <div className="list-context">
              <h1 id="view-title" data-testid="view-title">
                {title}
              </h1>
              <span className="library-total">{page.totalCount} 首</span>
            </div>
            <div className="library-tools">
              {showSort ? <SongSortControl sort={sort} onChange={setSort} /> : null}
              <LocateButton onClick={onLocate} />
              <SelectionModeButton active={selectionMode} onToggle={toggleSelectionMode} />
            </div>
          </div>

          <SongList
            songs={page.songs}
            search={search}
            loading={loading}
            isLast={page.isLast}
            readOnly={readOnly}
            currentSongId={snapshot.currentSongId}
            playing={snapshot.state === "playing"}
            locateSongId={locateSongId}
            onLocateSettled={onLocateSettled}
            selectionMode={selectionMode}
            selectedIds={selection.selectedIds}
            allLoadedSelected={allLoadedSelected}
            onToggleSelection={onToggleSelection}
            onToggleSelectAll={() => selection.toggleAllLoaded(page.songs.map((song) => song.id))}
            onContextMenu={onContextMenu}
            error={error}
            onRetry={retry}
            onLoadMore={loadMore}
            onClearSearch={() => setSearch("")}
            onPlay={onPlay}
            onFavorite={onFavorite}
            onPlayNext={onPlayNext}
            onOpenMenu={onOpenMenu}
          />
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
            onPlay(menuFor.song);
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
          onRefresh={refreshAfterSongMutation}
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
            reset();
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
