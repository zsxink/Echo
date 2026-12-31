/**
 * Song table (prototype `.table-wrap` + `.track-table`) with windowed rows.
 *
 * The prototype's DOM is reproduced exactly: one `.table-wrap` scroll container
 * holding the `.track-table` (`colgroup` / `thead` / `tbody`) or a state-specific
 * `.empty-results` / `.list-status` block.
 *
 * Windowing (task 10.6): a large library must never materialize tens of
 * thousands of rows, so only the viewport slice (plus overscan) renders, padded
 * by two `aria-hidden` spacer rows whose combined height keeps the scrollbar
 * proportional to the real song count. Rows are keyed by stable `SongId`; the
 * action menu is bound to the row's id so scrolling can never rebind it.
 *
 * Loading / search-empty / recoverable-error states are explicit and never
 * confuse an unfinished load with a full library (task 10.7).
 */

import { useEffect, useRef, useState } from "react";

import type { SongView } from "../../ipc/ipc-types.generated";
import { useCoverKeys } from "../../app/coverArt";
import { Icon } from "../../app/Icon";
import { SongRow } from "./SongRow";
import type { MenuAnchor } from "./SongMenu";

/** `.track-table tbody td { height: 46px }` — kept in sync with the stylesheet. */
const ROW_HEIGHT = 46;
const OVERSCAN = 6;

export interface SongListProps {
  readonly songs: readonly SongView[];
  readonly search: string;
  readonly loading: boolean;
  readonly isLast: boolean;
  readonly readOnly: boolean;
  /** The currently playing SongId, if any — drives the row playing indicator. */
  readonly currentSongId: string | null;
  /** True while playback is actually running — animates the current row's bars. */
  readonly playing: boolean;
  /** Stable ids selected by the owning workspace, including off-window rows. */
  readonly selectedIds?: ReadonlySet<string>;
  /** Selection controls and the extra column are visible only in this mode. */
  readonly selectionMode?: boolean;
  readonly allLoadedSelected?: boolean;
  readonly onToggleSelection?: (song: SongView) => void;
  readonly onToggleSelectAll?: () => void;
  readonly onContextMenu?: (song: SongView, anchor: MenuAnchor) => void;
  /** A recoverable load error (task 10.7); existing content is preserved. */
  readonly error?: string | null;
  readonly onRetry?: () => void;
  /** An optional "导入歌曲" entry shown on an empty (unsearched) library. */
  readonly onImport?: () => void;
  readonly emptyTitle?: string;
  readonly emptyDescription?: string;
  readonly onLoadMore: () => void;
  readonly onClearSearch: () => void;
  /** A locate intent (task 4.2): scroll the row for this SongId to the top of
   *  the visible area. The caller passes the playing SongId on click and stops
   *  passing it when the intent is done; `null`/undefined means no intent. The
   *  effect re-runs on `songs`/`isLast`/`loading` so a target still in a
   *  not-yet-loaded page keeps pulling pages until it is found. */
  readonly locateSongId?: string | null;
  /** Called when a locate intent settles: the target was found and scrolled
   *  (`"found"`), or the loaded list turned out to be complete without it
   *  (`"absent"`). The caller clears its intent here and voices the miss. */
  readonly onLocateSettled?: (result: "found" | "absent") => void;
  readonly onPlay: (song: SongView) => void;
  readonly onFavorite: (song: SongView, favorite: boolean) => void;
  readonly onPlayNext: (song: SongView) => void;
  /** Opens the row's `.song-more` menu, anchored to the control that opened it.
   *  The `song` passed here is what identifies the entry point — never the row
   *  element, which windowing can replace between two presses of the same
   *  control (fix-queue-trigger-toggle). */
  readonly onOpenMenu: (song: SongView, anchor: MenuAnchor) => void;
}

export function SongList(props: SongListProps) {
  const {
    songs,
    search,
    loading,
    isLast,
    readOnly,
    currentSongId,
    playing,
    selectedIds = new Set<string>(),
    selectionMode = false,
    allLoadedSelected = false,
    error,
    onRetry,
    locateSongId = null,
    onLoadMore,
    onLocateSettled,
  } = props;
  const [scrollTop, setScrollTop] = useState(0);
  const viewportRef = useRef<HTMLDivElement>(null);

  // A refresh clears the loaded page before the new first page arrives. The
  // component stays mounted during that gap, so its virtual offset must not
  // survive into the replacement data — otherwise the leading spacer leaves a
  // large blank area and the new list appears to start halfway down.
  useEffect(() => {
    if (songs.length !== 0) return;
    setScrollTop(0);
    if (viewportRef.current) viewportRef.current.scrollTop = 0;
  }, [songs.length]);

  const searching = search.trim().length > 0;

  // Visible window: viewport height from the scroll container, plus overscan.
  // Computed before any early return so the artwork hook below is called on
  // every render, in the same order, in every list state.
  const viewportHeight = viewportRef.current?.clientHeight ?? 520;
  const first = Math.max(0, Math.floor(scrollTop / ROW_HEIGHT) - OVERSCAN);
  const visibleCount = Math.min(
    songs.length - first,
    Math.ceil(viewportHeight / ROW_HEIGHT) + OVERSCAN * 2,
  );
  const visible = songs.slice(first, first + visibleCount);

  // Embedded artwork for the rendered window only (内置优先). Windowing is
  // what keeps this cheap: a 50k-song library asks about the rows on screen,
  // not the rows that exist.
  const coverKeys = useCoverKeys(visible.map((song) => song.id));

  // Locate intent (task 4.2). The table is windowed, so the target row may not
  // be rendered — scrolling is numeric (`index * ROW_HEIGHT`), never a DOM
  // lookup. A found row is aligned to the viewport top, clamped to the last
  // reachable position near the list end. A target not in the loaded rows pulls
  // the next page (when one exists and none is in flight); the `songs`/`loading`
  // dependencies re-run this once the page lands, so an unloaded target is
  // reached asynchronously. A last-page miss settles as `"absent"` so the caller
  // can voice it and clear the intent.
  useEffect(() => {
    if (!locateSongId) return;
    const viewport = viewportRef.current;
    const index = songs.findIndex((song) => song.id === locateSongId);
    if (index >= 0 && viewport) {
      const top = index * ROW_HEIGHT;
      const maxTop = Math.max(0, viewport.scrollHeight - viewport.clientHeight);
      const targetTop = Math.min(top, maxTop);
      setScrollTop(targetTop);
      viewport.scrollTop = targetTop;
      onLocateSettled?.("found");
      return;
    }
    if (!viewport) return;
    if (!isLast && !loading) {
      onLoadMore();
      return;
    }
    // Otherwise the list is complete (or a load is in flight); a complete list
    // without the target is the miss — the caller voices it and clears.
    if (isLast && !loading) onLocateSettled?.("absent");
  }, [locateSongId, songs, isLast, loading, onLoadMore, onLocateSettled]);

  if (loading && songs.length === 0) {
    return (
      <div className="list-status" role="status" aria-busy="true" data-testid="list-loading">
        <h2>正在载入…</h2>
      </div>
    );
  }

  if (songs.length === 0 && error) {
    // Empty *because* the query failed — show the cause + a retry, never a
    // fabricated "empty library".
    return (
      <div className="list-status is-error" data-testid="list-error" role="alert">
        <p>{error}</p>
        {onRetry ? (
          <button type="button" className="btn" onClick={onRetry}>
            重试
          </button>
        ) : null}
      </div>
    );
  }

  if (songs.length === 0) {
    return (
      <div className="table-wrap" data-testid="song-list" ref={viewportRef}>
        <div className="empty-results show" role="status" data-testid="list-empty">
          <h2>{searching ? "没有找到匹配的音乐" : (props.emptyTitle ?? "曲库为空")}</h2>
          <p>
            {searching
              ? "试试歌名、艺人或专辑中的其他关键词。"
              : (props.emptyDescription ?? "导入本机音乐文件后，Echo 会扫描、整理并在这里列出。")}
          </p>
          {searching ? (
            <button type="button" className="btn btn-primary" onClick={props.onClearSearch}>
              清除搜索
            </button>
          ) : readOnly ? (
            <p className="setting-help">当前音乐库为只读状态</p>
          ) : props.onImport ? (
            <button type="button" className="btn btn-primary" onClick={props.onImport}>
              导入歌曲
            </button>
          ) : null}
        </div>
      </div>
    );
  }

  return (
    <div
      className="table-wrap"
      data-testid="song-list"
      ref={viewportRef}
      aria-busy={loading}
      onScroll={(event) => {
        const el = event.currentTarget;
        setScrollTop(el.scrollTop);
        // Near the bottom → request the next page (task 10.5 keyset).
        if (el.scrollTop + el.clientHeight >= el.scrollHeight - ROW_HEIGHT * 4) {
          if (!isLast && !loading) onLoadMore();
        }
      }}
    >
      {error && songs.length > 0 ? (
        // Recoverable load error with existing content: a non-destructive banner
        // keeps prior results usable and offers retry (task 10.7).
        <div className="list-banner is-error" role="alert" data-testid="list-banner-error">
          <span>{error}</span>
          {onRetry ? (
            <button type="button" className="btn" onClick={onRetry}>
              重试
            </button>
          ) : null}
        </div>
      ) : null}
      <table className="track-table">
        <colgroup>
          {selectionMode ? <col className="col-sel selection-column" /> : null}
          <col className="col-num" />
          <col className="col-title" />
          <col className="col-album" />
          <col className="col-time" />
          <col className="col-actions" />
        </colgroup>
        <thead>
          <tr>
            {selectionMode ? (
              <th className="selection-column">
                <button
                  type="button"
                  className={`list-select-all${allLoadedSelected ? " active" : ""}`}
                  aria-label={allLoadedSelected ? "取消全选当前已加载歌曲" : "全选当前已加载歌曲"}
                  aria-pressed={allLoadedSelected}
                  disabled={songs.length === 0}
                  onClick={props.onToggleSelectAll}
                >
                  {allLoadedSelected ? <Icon name="check" /> : null}
                </button>
              </th>
            ) : null}
            <th className="col-num" scope="col" aria-label="序号">
              <span aria-hidden="true">#</span>
            </th>
            <th className="col-title" scope="col">
              歌曲
            </th>
            <th className="col-album" scope="col">
              专辑
            </th>
            <th className="col-time" scope="col">
              时长
            </th>
            <th className="col-actions" scope="col" aria-label="歌曲操作" />
          </tr>
        </thead>
        <tbody id="track-body">
          {first > 0 ? <tr aria-hidden="true" style={{ height: first * ROW_HEIGHT }} /> : null}
          {visible.map((song, offset) => (
            <SongRow
              key={song.id}
              song={song}
              index={first + offset + 1}
              readOnly={readOnly}
              nowPlaying={currentSongId !== null && song.id === currentSongId}
              playing={playing}
              selectionMode={selectionMode}
              bulkSelected={selectionMode && selectedIds.has(song.id)}
              coverKey={coverKeys.get(song.id) ?? null}
              /* The view's own functions, passed straight through: a closure
                 created per render would give every row a new identity and
                 defeat the row's memo (design §2.5). */
              onPlay={props.onPlay}
              onFavorite={props.onFavorite}
              onPlayNext={props.onPlayNext}
              onToggleSelection={props.onToggleSelection}
              onContextMenu={props.onContextMenu}
              onOpenMenu={props.onOpenMenu}
            />
          ))}
          {first + visibleCount < songs.length ? (
            <tr
              aria-hidden="true"
              style={{ height: (songs.length - first - visibleCount) * ROW_HEIGHT }}
            />
          ) : null}
        </tbody>
      </table>

      {loading ? (
        <div className="list-loading-more" role="status" data-testid="list-loading-more">
          正在加载更多…
        </div>
      ) : null}
    </div>
  );
}
