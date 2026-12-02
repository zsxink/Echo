/**
 * 批量选择的共享编排 (batch selection orchestration).
 *
 * 三个列表宿主（曲库工作区 / 歌单详情 / 歌手·专辑目录）都提供同一套批量能力：
 * 进入多选、右键打开批量菜单、批量收藏、批量入队、批量删除。这些逻辑曾经
 * 在三个文件里各写一遍（同一段收藏逻辑、同一段菜单编排、同一段退出多选），
 * 任何一处改动都必须同步另外两处 —— 这正是本模块要消除的重复。
 *
 * 宿主各自保留的只有「视图相关」的部分：
 *  - `refresh()`：批量写入成功后重新读取**本视图自己的**歌曲列表
 *    （曲库重新查询、歌单重新读成员、目录重新读详情）；
 *  - `onLibraryChanged()`：侧边栏需要重读自己的列表（仅歌单成员增删）；
 *  - `onAddToPlaylist()`：打开「添加到歌单」选择器；
 *  - `onRemoveFromPlaylist()`：视图特有的批量动作（歌单详情：从歌单移除）。
 *
 * 其余一切（乐观计数、已提交真相的发布、失败回滚、待投影的处理、撤销删除
 * 的 toast）都属于批量语义，在这里只有一份实现。
 */

import { useCallback, useMemo, useState, type RefObject } from "react";

import { notify } from "../../app/toast";
import type { SongView } from "../../ipc/ipc-types.generated";
import {
  formatBatchResult,
  pendingBatchItems,
  runDeleteBatch,
  runFavoriteBatch,
  runQueueBatch,
  undoDeleteBatch,
} from "./batchOperations";
import type { BatchResult } from "./batchOperations";
import { bumpLibraryCount, invalidateLibraryCounts } from "./libraryCounts";
import { publishSongUpdate } from "./songUpdates";
import { notifyBatchOutcome } from "./savedPendingNotice";
import { useMenuTrigger } from "./menuTrigger";
import type { MenuAnchor } from "./SongMenu";
import type { SongSelection } from "./useSongSelection";
import type { BatchSongActionHandlers } from "./BatchSongActions";

export interface BatchSongActionsOptions {
  /** The active library root — the saved-pending retry needs it. */
  readonly root: string;
  /** The songs currently selected in this view. */
  readonly selectedSongs: readonly SongView[];
  /** The view's own selection state (multi-select scope). */
  readonly selection: SongSelection;
  /** Re-read this view's song list after a committed mutation. */
  readonly refresh: () => void;
  /** Open the add-to-playlist picker for the given songs. */
  readonly onAddToPlaylist: (songs: readonly SongView[]) => void;
  /** The shell must re-read the sidebar list (playlist membership changed). */
  readonly onLibraryChanged?: () => void;
  /**
   * A view-specific batch action (歌单详情：从歌单移除). The hook owns the
   * surrounding orchestration (busy state, refresh, feedback, leaving
   * multi-select); the view only performs its own mutation.
   */
  readonly removeFromPlaylist?: (songs: readonly SongView[]) => Promise<BatchResult<SongView>>;
}

export interface BatchSongActionsController {
  /** Whether the view is in multi-select mode. */
  readonly selectionMode: boolean;
  /** Enter or leave multi-select mode. */
  readonly toggleSelectionMode: () => void;
  /** Leave multi-select mode and drop every pending batch surface. */
  readonly exitSelectionMode: () => void;
  /** The song the batch menu is anchored to, if it is open. */
  readonly batchMenuFor: { readonly song: SongView; readonly anchor: MenuAnchor } | null;
  /** The songs the open batch menu acts on. */
  readonly batchMenuSongs: readonly SongView[];
  /** The songs the delete confirmation is about to delete. */
  readonly batchDeleteFor: readonly SongView[] | null;
  /** Whether a batch write is in flight (the menus are read-only meanwhile). */
  readonly batchBusy: boolean;
  /** The batch menu's trigger attribution (the overlay stack needs it). */
  readonly batchMenuTriggerRef: RefObject<HTMLElement | null>;
  /** Open the batch menu for the pressed row. */
  readonly openBatchMenu: (song: SongView, anchor: MenuAnchor) => void;
  /** Close the batch menu. */
  readonly closeBatchMenu: () => void;
  /** Dismiss the delete confirmation without deleting anything. */
  readonly cancelBatchDelete: () => void;
  /** Run the confirmed batch delete (with its 撤销 window). */
  readonly confirmBatchDelete: () => Promise<void>;
  /** The handlers the shared `BatchSongMenu` renders. */
  readonly batchHandlers: BatchSongActionHandlers;
}

/**
 * The shared batch orchestration used by every song-list host.
 *
 * The batch menu is deliberately *not* a toggle: a second press on the same row
 * re-opens it for the current selection, which is the contract the multi-select
 * spec sets out (右键已选中歌曲保留选集) and what the batch suites assert. The
 * row is still recorded so the overlay stack treats the press as interior
 * rather than dismissing the menu out from under this very call.
 */
export function useBatchSongActions({
  root,
  selectedSongs,
  selection,
  refresh,
  onAddToPlaylist,
  onLibraryChanged,
  removeFromPlaylist,
}: BatchSongActionsOptions): BatchSongActionsController {
  const [selectionMode, setSelectionMode] = useState(false);
  const [batchMenuFor, setBatchMenuFor] = useState<{
    readonly song: SongView;
    readonly anchor: MenuAnchor;
  } | null>(null);
  const [batchDeleteFor, setBatchDeleteFor] = useState<readonly SongView[] | null>(null);
  const [batchBusy, setBatchBusy] = useState(false);
  const batchMenuTrigger = useMenuTrigger();

  // `selection.clear` is stable across renders, so exiting multi-select does
  // not re-trigger the view-change effects that reset the selection.
  const clearSelection = selection.clear;

  const exitSelectionMode = useCallback(() => {
    clearSelection();
    setBatchMenuFor(null);
    setBatchDeleteFor(null);
    setSelectionMode(false);
  }, [clearSelection]);

  const toggleSelectionMode = useCallback(() => {
    if (selectionMode) exitSelectionMode();
    else setSelectionMode(true);
  }, [exitSelectionMode, selectionMode]);

  const closeBatchMenu = useCallback(() => setBatchMenuFor(null), []);

  const openBatchMenu = useCallback(
    (song: SongView, anchor: MenuAnchor) => {
      if (!selection.isSelected(song.id)) selection.replace(song.id);
      batchMenuTrigger.record(song.id, false);
      setBatchMenuFor({ song, anchor });
    },
    [batchMenuTrigger, selection],
  );

  const batchMenuSongs = useMemo(() => {
    if (!batchMenuFor) return [];
    if (selectedSongs.some((song) => song.id === batchMenuFor.song.id)) return selectedSongs;
    return [batchMenuFor.song];
  }, [batchMenuFor, selectedSongs]);

  const requestBatchDelete = useCallback((songs: readonly SongView[]) => {
    setBatchDeleteFor(songs);
  }, []);

  const cancelBatchDelete = useCallback(() => setBatchDeleteFor(null), []);

  const notifyBatch = useCallback(
    (result: BatchResult<SongView>) => {
      // Per-item counts, with a same-operation 恢复 for committed-but-pending
      // items: a saved like whose view lags is not a failure, and retrying it
      // must reuse its identity rather than toggle it again.
      notifyBatchOutcome(result, {
        root,
        label: (song) => song.title ?? "未命名歌曲",
        onRecovered: refresh,
      });
    },
    [refresh, root],
  );

  const applyBatchFavorite = useCallback(
    async (favorite: boolean) => {
      const targets = selectedSongs.filter(
        (song) => song.availability === "available" && song.favorite !== favorite,
      );
      if (
        targets.length === 0 &&
        selectedSongs.every((song) => song.availability === "available")
      ) {
        notify("没有需要变更的歌曲");
        return;
      }
      setBatchBusy(true);
      try {
        bumpLibraryCount("favorites", favorite ? targets.length : -targets.length);
        const result = await runFavoriteBatch(selectedSongs, favorite);
        // Success and 已保存待更新 both carry the committed truth: publish it so
        // the row shows the like the directory already holds. Only a genuinely
        // unsaved item rolls the optimistic count back.
        for (const item of result.items) {
          if ((item.status === "success" || item.status === "pending") && item.value)
            publishSongUpdate(item.value);
        }
        if (result.failed > 0)
          bumpLibraryCount("favorites", favorite ? -result.failed : result.failed);
        // A pending item's projection still lags, so a re-query (and a count
        // re-read) would return the pre-commit state and make a saved like look
        // lost. Keep what the directory already confirmed.
        if (pendingBatchItems(result).length === 0) {
          refresh();
          invalidateLibraryCounts();
        }
        notifyBatch(result);
        exitSelectionMode();
      } catch {
        notify({ message: "批量操作失败，请重试", error: true });
      } finally {
        setBatchBusy(false);
      }
    },
    [exitSelectionMode, notifyBatch, refresh, selectedSongs],
  );

  const applyBatchQueue = useCallback(
    async (command: "enqueue" | "playNext") => {
      setBatchBusy(true);
      try {
        const result = await runQueueBatch(selectedSongs, command);
        notifyBatch(result);
        exitSelectionMode();
      } catch {
        notify({ message: "批量操作失败，请重试", error: true });
      } finally {
        setBatchBusy(false);
      }
    },
    [exitSelectionMode, notifyBatch, selectedSongs],
  );

  const applyBatchRemove = useCallback(async () => {
    if (!removeFromPlaylist) return;
    setBatchBusy(true);
    try {
      const result = await removeFromPlaylist(batchMenuSongs);
      refresh();
      onLibraryChanged?.();
      notifyBatch(result);
      exitSelectionMode();
    } catch {
      notify({ message: "批量操作失败，请重试", error: true });
    } finally {
      setBatchBusy(false);
    }
  }, [
    batchMenuSongs,
    exitSelectionMode,
    notifyBatch,
    onLibraryChanged,
    refresh,
    removeFromPlaylist,
  ]);

  const confirmBatchDelete = useCallback(async () => {
    if (!batchDeleteFor) return;
    const songs = batchDeleteFor;
    setBatchDeleteFor(null);
    setBatchBusy(true);
    const result = await runDeleteBatch(root, songs);
    refresh();
    onLibraryChanged?.();
    invalidateLibraryCounts();
    exitSelectionMode();
    setBatchBusy(false);
    const operations = result.items.flatMap((item) =>
      item.status === "success" && item.value ? [item.value] : [],
    );
    const details = result.items
      .filter((item) => item.status !== "success")
      .map((item) => `${item.item.title ?? "未命名歌曲"}：${item.message ?? "未完成"}`)
      .join("；");
    const baseMessage = `批量删除：${formatBatchResult(result)}`;
    if (operations.length === 0) {
      notify({ message: details ? `${baseMessage}。${details}` : baseMessage, error: true });
      return;
    }
    notify({
      message: `${baseMessage}，10 秒内可撤销${details ? `。${details}` : ""}`,
      actionLabel: "撤销",
      autoDismissMs: 10_000,
      onAction: () => {
        void undoDeleteBatch(root, operations).then((undo) => {
          refresh();
          onLibraryChanged?.();
          invalidateLibraryCounts();
          notify({
            message: `撤回删除：成功 ${undo.succeeded}，失败 ${undo.failed}`,
            error: undo.failed > 0,
          });
        });
      },
    });
  }, [batchDeleteFor, exitSelectionMode, onLibraryChanged, refresh, root]);

  const batchHandlers = useMemo<BatchSongActionHandlers>(
    () => ({
      onFavorite: (favorite: boolean) => {
        setBatchMenuFor(null);
        void applyBatchFavorite(favorite);
      },
      onAddToPlaylist: () => {
        setBatchMenuFor(null);
        onAddToPlaylist(batchMenuSongs);
      },
      onPlayNext: () => {
        setBatchMenuFor(null);
        void applyBatchQueue("playNext");
      },
      onEnqueue: () => {
        setBatchMenuFor(null);
        void applyBatchQueue("enqueue");
      },
      onDelete: () => {
        setBatchMenuFor(null);
        requestBatchDelete(batchMenuSongs);
      },
      ...(removeFromPlaylist
        ? {
            onRemoveFromPlaylist: () => {
              setBatchMenuFor(null);
              void applyBatchRemove();
            },
          }
        : {}),
    }),
    [
      applyBatchFavorite,
      applyBatchQueue,
      applyBatchRemove,
      batchMenuSongs,
      onAddToPlaylist,
      removeFromPlaylist,
      requestBatchDelete,
    ],
  );

  return {
    selectionMode,
    toggleSelectionMode,
    exitSelectionMode,
    batchMenuFor,
    batchMenuSongs,
    batchDeleteFor,
    batchBusy,
    batchMenuTriggerRef: batchMenuTrigger.triggerRef,
    openBatchMenu,
    closeBatchMenu,
    cancelBatchDelete,
    confirmBatchDelete,
    batchHandlers,
  };
}
