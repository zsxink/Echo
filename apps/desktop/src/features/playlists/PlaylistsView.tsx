/**
 * Playlist content view (task 10.9).
 *
 * A playlist is *the same workspace view* the prototype shows for 全部歌曲 —
 * `header.topbar` + `main.content` + `.library-view` (`.library-head` with the
 * playlist title, its member count and the view tools, then the shared
 * `.table-wrap` song table). It used to sit inside its own `.workspace` grid,
 * which is why it read as a different application.
 *
 * Playlist-level actions live in `.library-tools` as prototype `.tool-button`s
 * (编辑歌单 / 删除歌单), matching the standalone prototype. Deleting a playlist
 * never deletes a song file.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { BridgeError, bridge } from "../../bridge";
import { usePlayerSnapshot } from "../../player/playerStore";
import type { PagedSongs, SongView } from "../../ipc/ipc-types.generated";
import {
  BatchSongMenu,
  SelectionModeButton,
  formatSongSort,
  runRemoveFromPlaylistBatch,
  useSongSelection,
  SongList,
  SORT_FIELDS,
  SongSortControl,
  useStoredSongSort,
  invalidateLibraryCounts,
  patchSongList,
  subscribeSongUpdates,
  setSongFavorite,
  subscribeLibraryInvalidations,
  ConfirmationDialog,
  SongMenu,
  type SongSort,
  useLocateSong,
  LocateButton,
  useSongMenuAnchor,
  useBatchSongActions,
} from "../library";
import { PlaylistNameDialog } from "./PlaylistNameDialog";
import { AddToPlaylistDialog } from "./AddToPlaylistDialog";
import { Icon } from "../../app/Icon";
import type { MenuAnchor } from "../library";
import { Topbar } from "../../app/shell";
import { notify } from "../../app/toast";
import { subscribeSearchFocus } from "../../app/searchFocus";

export interface PlaylistsViewProps {
  readonly playlistId: string;
  /** The playlist's display name, resolved by the shell. */
  readonly title: string;
  readonly coverKey?: string;
  readonly automaticCoverKey?: string;
  readonly hasCustomCover?: boolean;
  readonly root: string;
  /** Authoritative sibling names from the shell, for local rename validation. */
  readonly existingNames: readonly string[];
  readonly readOnly: boolean;
  /** The playlist no longer exists — the shell returns to 全部歌曲. */
  readonly onDeleted?: () => void;
  /** A playlist mutation landed; the shell re-reads the sidebar list. */
  readonly onLibraryChanged?: () => void;
}

export function PlaylistsView({
  playlistId,
  title,
  coverKey,
  automaticCoverKey,
  hasCustomCover = false,
  root,
  existingNames,
  readOnly,
  onDeleted,
  onLibraryChanged,
}: PlaylistsViewProps) {
  const [members, setMembers] = useState<readonly SongView[]>([]);
  const [catalogRevision, setCatalogRevision] = useState(0);
  const [sort, setSort] = useStoredSongSort(`playlist:${playlistId}`);
  const [name, setName] = useState(title);
  const [searchText, setSearchText] = useState("");
  // 视图 → 搜索（Cmd+F，issue #73）聚焦歌单详情自己的搜索框。
  const searchInputRef = useRef<HTMLInputElement>(null);
  useEffect(() => subscribeSearchFocus(() => searchInputRef.current?.focus()), []);
  const [searching, setSearching] = useState(false);
  // 歌单内搜索（playlist-search-locate-import）：非空搜索词由后端 `search`
  // 命令在“当前歌单”范围内分页返回；空词时 `searched` 为 null，视图回退到
  // 全量成员列表（保留追加顺序语义与批量操作）。
  const [searched, setSearched] = useState<PagedSongs | null>(null);
  const searchRequest = useRef(0);
  // 歌单内搜索的续页游标（fix-playlist-search-pagination）。游标放 ref 而非
  // state：它不参与渲染，放 state 只会多一次无谓重渲染。首屏返回的 nextCursor
  // 写入这里，滚动触底时作为 `cursor` 传回后端取下一页。
  const searchCursor = useRef<string | undefined>(undefined);
  // The single-song menu's anchor and trigger attribution are shared with the
  // library workspace and the directory view (issue #33).
  const { menuFor, trigger: menuTrigger, setMenuFor } = useSongMenuAnchor();
  const [addToPlaylistFor, setAddToPlaylistFor] = useState<readonly SongView[] | null>(null);
  const [renaming, setRenaming] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const request = useRef(0);
  const snapshot = usePlayerSnapshot();
  const { locateSongId, onLocate, onLocateSettled } = useLocateSong();
  const selectionKey = `${playlistId}|${sort.field}|${sort.direction}`;
  const selection = useSongSelection(selectionKey);
  const clearSelection = selection.clear;

  // The shell owns the list; keep the optimistic name in step with it.
  useEffect(() => setName(title), [title]);

  const loadMembers = useCallback(() => {
    const id = ++request.current;
    void bridge
      .call("playlist_members", { playlistId })
      // A malformed payload degrades to an empty list instead of tearing down
      // the whole view (the IPC contract says this is always an array).
      .then((value: unknown) => {
        if (id !== request.current) return;
        if (Array.isArray(value)) {
          // The native command already returns newest playlist additions
          // first. Keep that order for both the rendered list and playback.
          setMembers(value as SongView[]);
          clearSelection();
          setLoadError(null);
        }
      })
      .catch(() => {
        if (id === request.current) setLoadError("加载歌单失败，请重试");
      });
  }, [clearSelection, playlistId]);

  useEffect(
    () => subscribeLibraryInvalidations(() => setCatalogRevision((value) => value + 1)),
    [],
  );
  useEffect(loadMembers, [catalogRevision, loadMembers]);

  // Favorite mutations carry the changed row. Patch both normal and searched
  // lists directly, so a heart does not issue another full member-list read.
  useEffect(
    () =>
      subscribeSongUpdates((updated) => {
        setMembers((current) => patchSongList(current, updated));
        setSearched((current) => {
          if (!current) return current;
          const items = patchSongList(current.items, updated);
          return items === current.items ? current : { ...current, items };
        });
      }),
    [],
  );

  // 歌单内搜索：非空词走后端 `search`（限定当前歌单），空词清空搜索结果
  // 让视图回退到全量成员。相同 playlistId + 排序下改变搜索词才重新请求。
  //
  // `cursor` 为 undefined 时取首屏；续页由 `loadMoreSearchResults` 以当前游标
  // 再次调用本函数，追加到既有结果之后。每次调用都自增 `searchRequest`，
  // 因此搜索词/排序/歌单变化与并发续页共用同一个失效裁决：只有最新一次请求
  // 的结果可以写入界面（对齐 useSongs 的 reqId 语义）。
  const playlistsMemberSearch = useCallback(
    (query: string, cursor?: string) => {
      const trimmed = query.trim();
      const id = ++searchRequest.current;
      if (trimmed.length === 0) {
        searchCursor.current = undefined;
        setSearched(null);
        setSearching(false);
        return;
      }
      setSearching(true);
      void bridge
        .call("search", {
          query: trimmed,
          inFavorites: false,
          // IPC key is `playlist` (Tauri's camelCase of Rust's `playlist` param).
          playlist: playlistId,
          sort: formatSongSort(sort),
          cursor: cursor ?? null,
          limit: 200,
        })
        .then((value) => {
          if (id !== searchRequest.current) return;
          const page = value as PagedSongs;
          searchCursor.current = page.nextCursor;
          setSearched((prev) =>
            // 续页追加到既有结果之后；首屏（无 cursor）整体替换。totalCount
            // 取后端每页返回的权威命中数，续页不重算——标题必须始终是完整
            // 命中总数，而不是已加载行数。
            cursor && prev ? { ...page, items: [...prev.items, ...page.items] } : page,
          );
          setSearching(false);
          if (cursor === undefined) clearSelection();
        })
        .catch((err: unknown) => {
          if (id !== searchRequest.current) return;
          setSearching(false);
          if (cursor !== undefined && err instanceof BridgeError && err.code === "conflict") {
            // 游标过期：音乐库在两页之间被改动（导入/扫描/收藏都推进
            // library_roots.updated_at），后端以 "catalog changed; restart
            // pagination" 拒绝旧游标。**必须**丢弃它——留着的话每次滚动触底都会
            // 拿同一个已被拒绝的游标再失败一次，永远翻不下去。改从当前搜索词的
            // 首屏重查；首屏不带游标，后端不会比对修订号，故不会再次冲突。
            searchCursor.current = undefined;
            playlistsMemberSearch(query);
            return;
          }
          notify({ message: "搜索歌单失败，请重试", error: true });
        });
    },
    [clearSelection, playlistId, sort],
  );

  useEffect(() => {
    // 条件（搜索词/排序/歌单）变化 → 丢弃旧游标，重新取首屏。
    searchCursor.current = undefined;
    playlistsMemberSearch(searchText);
  }, [catalogRevision, playlistsMemberSearch, searchText]);

  // 歌曲列表触底续页（fix-playlist-search-pagination）。成员列表走
  // `playlist_members` 全量返回、不分页，其 `isLast` 恒为 true，SongList 不会
  // 触发本回调；搜索态才真正取下一页。游标为空表示已到末页，无须再请求。
  const loadMoreSearchResults = useCallback(() => {
    const cursor = searchCursor.current;
    if (searchText.trim().length === 0 || !cursor || searching) return;
    playlistsMemberSearch(searchText, cursor);
  }, [playlistsMemberSearch, searchText, searching]);

  const refreshAfterSongMutation = useCallback(() => {
    loadMembers();
    onLibraryChanged?.();
  }, [loadMembers, onLibraryChanged]);

  async function deletePlaylist() {
    setConfirmDelete(false);
    try {
      await bridge.call("delete_playlist", { id: playlistId });
      invalidateLibraryCounts();
      onLibraryChanged?.();
      onDeleted?.();
    } catch {
      notify({ message: "删除歌单失败", error: true });
    }
  }

  const onPlay = useCallback(
    (song: SongView) => {
      // The desktop resolves the playlist context itself; the UI submits only
      // the selected song plus the active in-playlist filter. A search-preset
      // view therefore plays exactly the filtered queue, never the whole
      // playlist (spec: 歌单搜索后播放队列与筛选后列表一致).
      bridge.fireAndForget("play_playlist_context", {
        playlist: playlistId,
        selectedSong: song.id,
        query: searchText.trim() || null,
      });
    },
    [playlistId, searchText],
  );

  const onFavorite = useCallback(
    (song: SongView, favorite: boolean) => {
      void setSongFavorite(song, favorite, {
        root,
        onRecovered: loadMembers,
        onFailure: () => notify({ message: "收藏失败，请重试", error: true }),
      });
    },
    [loadMembers, root],
  );

  const onEnqueue = useCallback((song: SongView) => {
    void bridge
      .call("queue_command", { command: "enqueue", songId: song.id })
      .then(() => notify(`已将 ${song.title ?? "歌曲"} 加入播放队列`))
      .catch(() => notify({ message: "加入播放队列失败，请重试", error: true }));
  }, []);

  // The rows are memoized, so every callback they receive must keep its
  // identity across renders: a fresh closure here would re-render every
  // visible row on every snapshot publish (design §2.5).
  const onPlayNext = useCallback((song: SongView) => {
    bridge.fireAndForget("queue_command", { command: "playNext", songId: song.id });
  }, []);

  async function removeMember(song: SongView) {
    try {
      await bridge.call("remove_playlist_song", { playlist: playlistId, song: song.id });
      loadMembers();
      onLibraryChanged?.();
      setMenuFor(null);
    } catch {
      notify({ message: "移除歌曲失败，请重试", error: true });
    }
  }

  // The two linear derivations over the *unpaginated* member list are
  // memoized: the playlist view re-renders whenever the player publishes a
  // snapshot, and recomputing them per render walked the whole list for
  // nothing (design §2.5).
  const unavailableCount = useMemo(
    () => members.filter((song) => song.availability !== "available").length,
    [members],
  );
  const sortedMembers = useMemo(() => sortPlaylistMembers(members, sort), [members, sort]);
  // 搜索态展示后端筛选结果，空词回退到全量成员；批量/全选按当前显示集作用。
  const displayedSongs = searched ? searched.items : sortedMembers;
  const selectedSongs = useMemo(
    () => displayedSongs.filter((song) => selection.selectedIds.has(song.id)),
    [displayedSongs, selection.selectedIds],
  );
  const allLoadedSelected = useMemo(
    () =>
      displayedSongs.length > 0 &&
      displayedSongs.every((song) => selection.selectedIds.has(song.id)),
    [displayedSongs, selection.selectedIds],
  );

  // 从歌单移除 is this view's own batch action: the shared hook owns the
  // orchestration (busy state, refresh, feedback, leaving multi-select) and
  // this view only performs the mutation itself.
  const removeMembers = useCallback(
    async (songs: readonly SongView[]) => runRemoveFromPlaylistBatch(playlistId, songs),
    [playlistId],
  );

  // The bulk-mode state machine (enter/leave multi-select, the batch menu and
  // every batch write) is shared with the library workspace and the directory
  // view.
  const batch = useBatchSongActions({
    root,
    selectedSongs,
    selection,
    refresh: loadMembers,
    onAddToPlaylist: setAddToPlaylistFor,
    onLibraryChanged,
    removeFromPlaylist: removeMembers,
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
    // A different playlist is a different selection context; leave multi-
    // select before showing its members. The search term belongs to the
    // playlist being left too — this instance survives an A → B switch, so
    // without this reset B would open filtered by A's query. The derived
    // search state (searched/searching/cursor) resets through the search
    // effect's empty-query branch, exactly as a manual clear does.
    exitSelectionMode();
    setSearchText("");
  }, [exitSelectionMode, playlistId]);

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
      <Topbar title={name}>
        <label className="search" data-testid="playlist-search-field">
          <Icon name="search" />
          <input
            ref={searchInputRef}
            type="search"
            placeholder="搜索歌曲、艺人或专辑"
            value={searchText}
            onChange={(event) => setSearchText(event.target.value)}
          />
        </label>
      </Topbar>

      <main className="content">
        <div className="library-view" data-testid="playlist-view">
          <div className="library-head">
            <div className="list-context">
              <h1 id="view-title" data-testid="view-title">
                {name}
              </h1>
              <span className="library-total">
                {searched ? `${searched.totalCount} 首` : `${members.length} 首`}
              </span>
            </div>
            <div className="library-tools">
              <SongSortControl
                sort={sort}
                onChange={setSort}
                fields={SORT_FIELDS.filter(({ value }) => value !== "album")}
              />
              <LocateButton onClick={onLocate} />
              <SelectionModeButton active={selectionMode} onToggle={toggleSelectionMode} />
              <button
                type="button"
                className="tool-button"
                disabled={readOnly}
                onClick={() => setRenaming(true)}
              >
                <Icon name="edit" />
                编辑歌单
              </button>
              <button
                type="button"
                className="tool-button"
                disabled={readOnly}
                onClick={() => setConfirmDelete(true)}
              >
                <Icon name="trash" />
                删除歌单
              </button>
            </div>
          </div>

          <p className="playlist-summary">
            共 {searched ? searched.totalCount : members.length} 首
            {!searched && unavailableCount > 0 ? `（${unavailableCount} 首不可用）` : ""}
          </p>
          {loadError ? (
            <button type="button" className="btn" onClick={loadMembers}>
              {loadError}
            </button>
          ) : null}

          <SongList
            songs={displayedSongs}
            search={searchText}
            loading={searching}
            isLast={searched ? searched.isLast : true}
            readOnly={readOnly}
            currentSongId={snapshot.currentSongId}
            playing={snapshot.state === "playing"}
            locateSongId={locateSongId}
            onLocateSettled={onLocateSettled}
            selectionMode={selectionMode}
            selectedIds={selection.selectedIds}
            allLoadedSelected={allLoadedSelected}
            onToggleSelection={onToggleSelection}
            onToggleSelectAll={() =>
              selection.toggleAllLoaded(displayedSongs.map((song) => song.id))
            }
            onContextMenu={onContextMenu}
            onLoadMore={loadMoreSearchResults}
            onClearSearch={() => setSearchText("")}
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
            bridge.fireAndForget("queue_command", {
              command: "playNext",
              songId: menuFor.song.id,
            });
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
            // Reuse the same selection dialog the batch path uses: a single
            // song opens the picker just as it does in the library workspace.
            setAddToPlaylistFor([menuFor.song]);
            setMenuFor(null);
          }}
          onRefresh={refreshAfterSongMutation}
          extraActions={
            <button
              type="button"
              className="menu-action danger"
              onClick={() => void removeMember(menuFor.song)}
            >
              <Icon name="trash" />
              从歌单移除
            </button>
          }
        />
      ) : null}

      {selectionMode && batchMenuFor && batchMenuSongs.length > 0 ? (
        <BatchSongMenu
          anchor={batchMenuFor.anchor}
          songs={batchMenuSongs}
          readOnly={readOnly || batchBusy}
          inPlaylist
          handlers={batchHandlers}
          triggerRef={batch.batchMenuTriggerRef}
          onClose={batch.closeBatchMenu}
        />
      ) : null}

      {addToPlaylistFor ? (
        <AddToPlaylistDialog
          songIds={addToPlaylistFor.map((song) => song.id)}
          songs={addToPlaylistFor}
          root={root}
          readOnly={readOnly || batchBusy}
          onClose={() => setAddToPlaylistFor(null)}
          onDone={() => {
            loadMembers();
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

      {renaming ? (
        <PlaylistNameDialog
          mode="edit"
          playlistId={playlistId}
          root={root}
          initialName={name}
          initialCoverKey={coverKey}
          automaticCoverKey={automaticCoverKey}
          hasCustomCover={hasCustomCover}
          existingNames={existingNames}
          onClose={() => setRenaming(false)}
          onDone={(next) => {
            setName(next);
            onLibraryChanged?.();
          }}
        />
      ) : null}

      {confirmDelete ? (
        <ConfirmationDialog
          title={`删除歌单「${name}」？`}
          description="只会删除歌单本身，音乐库中的歌曲文件不会被删除。"
          confirmLabel="确认删除歌单"
          onConfirm={() => void deletePlaylist()}
          onCancel={() => setConfirmDelete(false)}
        />
      ) : null}
    </>
  );
}

/** The native list is newest membership first. Other choices sort only this
 * playlist's loaded members, keeping its membership order as the tie-break. */
function sortPlaylistMembers(members: readonly SongView[], sort: SongSort): readonly SongView[] {
  const indexed = members.map((song, index) => ({ song, index }));
  const direction = sort.direction === "asc" ? 1 : -1;
  const compareText = (left: string | undefined, right: string | undefined) =>
    (left ?? "").localeCompare(right ?? "", "zh-Hans-CN", { sensitivity: "base" });
  indexed.sort((left, right) => {
    if (sort.field === "addedAt") {
      return sort.direction === "desc" ? left.index - right.index : right.index - left.index;
    }
    let value = 0;
    switch (sort.field) {
      case "title":
        value = compareText(left.song.title, right.song.title);
        break;
      case "artist":
        value = compareText(left.song.artist, right.song.artist);
        break;
      case "album":
        value = compareText(
          left.song.album?.trim() || "未知专辑",
          right.song.album?.trim() || "未知专辑",
        );
        break;
      case "playCount":
        value = left.song.playCount - right.song.playCount;
        break;
    }
    return value === 0 ? left.index - right.index : value * direction;
  });
  return indexed.map(({ song }) => song);
}
