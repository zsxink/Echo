/**
 * 播放队列面板 (task 11.2) — the prototype's `#queue-panel.dock-panel`.
 *
 * Renders the authoritative queue projection: the current entry followed by
 * the pending entries, each with a cover block, title + secondary line and
 * duration, and per-entry failed / blocked state surfaced. The header carries
 * the queue size and 清空待播 (clear pending).
 *
 * The queue projection is the single source of truth — this panel never
 * fabricates a queue. Clearing pending removes only *pending* entries: the
 * current song keeps playing and neither the library nor playlists are
 * touched. Blocked (unavailable/missing) and failed entries stay visible so
 * the user understands why an item did not play.
 *
 * The list is windowed: only the rows inside the visible area (plus a small
 * margin) exist in the DOM, and the space of the rows above and below them is
 * held by the scroll padding. A 5000-entry queue therefore costs a handful of
 * rows, not 5000 (DP-R03).
 */

import { useLayoutEffect, useRef, useState, type RefObject } from "react";

import { assetUrl, bridge } from "../../bridge";
import { OverlayTier, useFocusTrap, useOverlay } from "../../app/overlays";
import { Icon } from "../../app/Icon";
import { usePlayerQueue, usePlayerUi, playerStore } from "../../player/playerStore";
import { coverClass, formatDuration } from "../library";

/** The design baseline for one queue row (`--queue-row-height`). */
const ROW_HEIGHT = 44;
/** The panel's initial visible area holds at most this many rows. */
const VISIBLE_ROWS = 8;
/** The rows kept above and below the visible area, so a scroll does not
 *  immediately expose an empty edge. */
const OVERSCAN = 4;
const DEFAULT_VIEWPORT_HEIGHT = ROW_HEIGHT * VISIBLE_ROWS;

function clampScrollTop(top: number, count: number, pitch: number, viewportHeight: number): number {
  return Math.min(Math.max(0, top), Math.max(0, count * pitch - viewportHeight));
}

function QueueCover({
  coverKey,
  identity,
}: {
  readonly coverKey: string | null;
  readonly identity: string;
}) {
  const [failed, setFailed] = useState(false);
  if (!coverKey || failed) {
    return (
      <span className={`queue-cover-fallback ${coverClass(identity)}`} aria-label="无封面">
        <Icon name="note" />
      </span>
    );
  }
  return (
    <img
      loading="lazy"
      decoding="async"
      className="queue-cover"
      src={assetUrl(coverKey, "list")}
      alt=""
      data-testid="queue-cover-image"
      onError={() => setFailed(true)}
    />
  );
}

export function QueuePanel({
  triggerRef,
}: {
  readonly triggerRef?: RefObject<HTMLElement | null>;
}) {
  const queue = usePlayerQueue();
  const ui = usePlayerUi();
  const panelRef = useRef<HTMLElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  // The measured row pitch and viewport height. The CSS owns the sizes, so
  // the window is measured from the rendered list instead of being guessed
  // from a constant that could drift away from the stylesheet.
  const [metrics, setMetrics] = useState({
    pitch: ROW_HEIGHT,
    viewportHeight: DEFAULT_VIEWPORT_HEIGHT,
  });
  // Queue panel is a `Menu`-tier overlay: Escape closes it via the single stack,
  // focus is trapped, and focus returns to the open control. Hooks are hoisted
  // above the early return (Rules of Hooks) and no-op while closed.
  //
  // `triggerRef` is the player bar's queue button, which is *not* a descendant of
  // the popover (moving the popover inside the bar would make `backdrop-filter`/
  // `transform` on `.playerbar` its containing block). Registering it keeps a
  // second press on that button from reading as an outside press — which closed
  // the panel only for the same gesture's `click` to re-open it.
  const close = () => playerStore.setQueueOpen(false);
  useOverlay({
    tier: OverlayTier.Menu,
    onClose: close,
    containerRef: panelRef,
    triggerRef,
    enabled: ui.queueOpen,
  });
  useFocusTrap(panelRef, ui.queueOpen);

  const entries = queue.entries;

  useLayoutEffect(() => {
    const list = listRef.current;
    if (!list) {
      // Closing the panel or emptying the queue destroys the scroll container,
      // but QueuePanel itself stays mounted.
      setScrollTop(0);
      return;
    }
    const row = list.querySelector<HTMLElement>(".queue-item");
    const gap = parseFloat(getComputedStyle(list.firstElementChild as Element).rowGap) || 0;
    const height = row?.getBoundingClientRect().height ?? 0;
    const pitch = height > 0 ? height + gap : ROW_HEIGHT;
    const viewportHeight = list.clientHeight || DEFAULT_VIEWPORT_HEIGHT;
    setMetrics((current) =>
      current.pitch === pitch && current.viewportHeight === viewportHeight
        ? current
        : { pitch, viewportHeight },
    );
    // A fresh container starts at zero. When the existing queue shrinks,
    // update both the DOM and its React mirror before the next paint.
    const top = clampScrollTop(list.scrollTop, entries.length, pitch, viewportHeight);
    if (list.scrollTop !== top) list.scrollTop = top;
    setScrollTop(list.scrollTop);
  }, [entries.length, ui.queueOpen]);

  if (!ui.queueOpen) {
    return null;
  }

  const hasPending = entries.some((entry) => !entry.isCurrent);
  // Bound the range in render as well: the first render of a smaller queue
  // can still see the previous scroll offset, before the layout effect runs.
  const visibleTop = clampScrollTop(
    scrollTop,
    entries.length,
    metrics.pitch,
    metrics.viewportHeight,
  );
  const first = Math.max(0, Math.floor(visibleTop / metrics.pitch) - OVERSCAN);
  const last = Math.min(
    entries.length,
    Math.ceil((visibleTop + metrics.viewportHeight) / metrics.pitch) + OVERSCAN,
  );
  const visible = entries.slice(first, last);

  function command(action: string) {
    bridge.fireAndForget("queue_command", { command: action });
  }

  return (
    <section
      id="queue-panel"
      className="dock-panel"
      data-testid="queue-panel"
      role="dialog"
      aria-modal="false"
      aria-label="播放队列"
      ref={panelRef}
    >
      <div className="dock-head">
        <h3>
          播放队列<span className="dock-count-pill">{entries.length} 首</span>
        </h3>
        <div className="dock-head-tools">
          {entries.some((entry) => entry.blocked) ? (
            <button type="button" className="btn btn-sm" onClick={() => command("retryBlocked")}>
              重试不可用项
            </button>
          ) : null}
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            disabled={!hasPending}
            onClick={() => command("clearPending")}
            data-testid="clear-queue"
          >
            清空待播
          </button>
          <button
            type="button"
            className="icon-btn dock-close"
            aria-label="关闭播放队列"
            onClick={close}
          >
            <Icon name="close" />
          </button>
        </div>
      </div>

      {entries.length === 0 ? (
        <div key="queue-empty" className="queue-empty show" data-testid="queue-empty">
          <p>队列为空</p>
          <button type="button" className="btn" onClick={close}>
            浏览曲库
          </button>
        </div>
      ) : (
        <div
          key="queue-list"
          className="queue-list"
          data-testid="queue-list"
          ref={listRef}
          onScroll={(event) => setScrollTop(event.currentTarget.scrollTop)}
        >
          <div
            className="queue-window"
            style={{
              paddingTop: first * metrics.pitch,
              paddingBottom: (entries.length - last) * metrics.pitch,
            }}
          >
            {visible.map((entry) => (
              <button
                type="button"
                key={entry.entryId}
                className={[
                  "queue-item",
                  entry.isCurrent ? "is-current" : "",
                  entry.failed ? "is-failed" : "",
                  entry.blocked ? "is-blocked" : "",
                ]
                  .filter(Boolean)
                  .join(" ")}
                aria-current={entry.isCurrent ? "true" : undefined}
                aria-label={`播放 ${entry.title ?? "未知歌曲"}`}
                disabled={entry.blocked || entry.failed}
                onClick={() =>
                  bridge.fireAndForget("queue_command", {
                    command: "playEntry",
                    entryId: entry.entryId,
                  })
                }
              >
                <QueueCover coverKey={entry.coverKey} identity={entry.songId ?? entry.entryId} />
                <span className="queue-item-text">
                  <b>{entry.title ?? "未知歌曲"}</b>
                  <span className="q-artist">
                    {entry.isCurrent ? <span>当前曲目 · </span> : null}
                    <span>
                      {entry.blocked
                        ? "暂时不可用，可在音乐库恢复后重试"
                        : entry.failed
                          ? "加载失败"
                          : (entry.artist ?? "未知艺人")}
                    </span>
                  </span>
                </span>
                <span className="q-time">
                  {entry.durationS === null ? "时长未知" : formatDuration(entry.durationS)}
                </span>
              </button>
            ))}
          </div>
        </div>
      )}
    </section>
  );
}
