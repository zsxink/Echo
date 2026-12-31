/**
 * 常驻播放栏 (task 11.1) — the prototype's `footer.playerbar`.
 *
 * Four regions, exactly as `docs/interface-terminology.md` names them:
 *   播放进度条   a window-wide `.progress-line` on the bar's top edge
 *   当前播放区   mini record + title/artist, and the entry point to 沉浸式播放器
 *   传输控制区   收藏 / 上一首 / 播放暂停 / 下一首 / 播放模式
 *   音频与队列区 静音 + 音量滑块 + 播放队列
 *
 * Every value comes from the authoritative `PlayerSnapshot`; a rejected command
 * simply leaves the snapshot unchanged (the rollback lives in the Rust actor).
 *
 * 空播放态: the bar is persistent chrome, so it **always** draws its four
 * regions — an idle player shows an empty 当前播放区 (vinyl placeholder + a
 * muted dash) beside the transport controls instead of collapsing into a
 * "未在播放" sentence, and instead of leaving stale old information behind. The
 * controls stay visible but disabled, because an empty queue has nothing to act
 * on; only the volume and the queue toggle (both independent of the current
 * track) stay live.
 *
 * 内置封面: the artwork embedded in the playing file (内置优先) is
 * resolved through the same `song_cover_keys` batch lookup the song list uses;
 * a song with no embedded artwork keeps the prototype's vinyl placeholder.
 *
 * The seek range follows fractional position updates from the player. Arrow
 * keys seek by 5 seconds, and volume uses `step=0.05` (task 11.8).
 * PlayerProgress owns the position subscription and the interpolated fill.
 */

import { useEffect, useState, type CSSProperties, type RefObject } from "react";

import { assetUrl, bridge } from "../../bridge";
import { usePlayerSnapshot, usePlayerUi, playerStore } from "../../player/playerStore";
import { useCoverKeys } from "../../app/coverArt";
import { Icon } from "../../app/Icon";
import { useSongDetail } from "./useSongDetail";
import { invalidateLibrary, setSongFavorite } from "../library";
import { useOptionalCollectionNavigation } from "../library";

import { EffectsTrigger } from "./EffectsTrigger";
import { savedLibraryOperation } from "../../bridge/libraryPersistence";
import { PlayerProgress } from "./PlayerProgress";
import { modeFor } from "./playbackModes";

export function PlayerBar({
  root,
  queueTriggerRef,
}: {
  /** Active library root; the 收藏 retry needs it to address the same commit. */
  readonly root?: string;
  readonly queueTriggerRef?: RefObject<HTMLButtonElement>;
}) {
  const snapshot = usePlayerSnapshot();
  const ui = usePlayerUi();
  const detail = useSongDetail(snapshot.currentSongId);
  // Issue #118: the bar is chrome outside the workspace, so it asks the shell
  // through the same optional context the list rows use.
  const navigation = useOptionalCollectionNavigation();
  // A cover asset can disappear under a live key (the cache is garbage-collected
  // outside the referenced keep-set). A broken image would be worse than the
  // vinyl placeholder, so a load failure falls back to it — remembered per song
  // so a later track still gets its own attempt.
  //
  // The memory is keyed by `songId ?? coverKey`: a file opened from the file
  // browser has no library id, and keying on `songId` alone compares the
  // initial `null` against that `null` — false — which disabled the artwork of
  // every temporary item while the immersive view (same lookup, `?? coverKey`)
  // drew it fine.
  const [failedCoverId, setFailedCoverId] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);
  const [importResult, setImportResult] = useState<string | null>(null);

  const hasCurrent = snapshot.currentQueueEntryId !== null;
  const isTemporary = hasCurrent && snapshot.currentCanImport;
  const songId = snapshot.currentSongId;

  useEffect(() => {
    // A completion message belongs to the entry that was imported. Do not
    // leave it attached to a different temporary song if the user navigates
    // while the import request is in flight.
    setImportResult(null);
  }, [snapshot.currentQueueEntryId]);

  // 内置封面 (内置优先): one batched lookup per mounted bar, skipped
  // entirely while nothing is current (an empty id list is never requested).
  const coverKeys = useCoverKeys(songId ? [songId] : []);
  const coverKey = songId ? (coverKeys.get(songId) ?? null) : (snapshot.currentCoverKey ?? null);
  const artwork =
    coverKey && failedCoverId !== (songId ?? coverKey) ? assetUrl(coverKey, "list") : null;

  // mpv can report duration after its paused restore snapshot. The library
  // detail is already authoritative metadata for this song, so use it as a
  // temporary range fallback: restored progress is immediately visible and
  // seekable without waiting for the user to press Play.
  const duration = snapshot.duration ?? detail?.durationS ?? 0;
  // The real title/artist once `song_detail` answers; a temporary item carries
  // its own display name in the snapshot and has no library detail at all.
  const title = isTemporary ? snapshot.currentTitle : (detail?.title ?? snapshot.currentTitle);
  const artist =
    detail?.artist ?? snapshot.currentArtist ?? (detail || isTemporary ? "未知艺人" : null);
  const expandLabel = ui.immersiveOpen ? "收起播放器" : "展开当前歌曲详情";

  function toggleImmersive() {
    playerStore.setImmersiveOpen(!ui.immersiveOpen);
  }

  function openArtist(artistKey: string) {
    playerStore.setFocusOpen(false);
    playerStore.setImmersiveOpen(false);
    playerStore.setQueueOpen(false);
    playerStore.setEffectsOpen(false);
    navigation?.openArtist(artistKey);
  }

  function command(action: string) {
    // Coarse player control; the Rust coordinator owns the queue + snapshot.
    bridge.fireAndForget("player_control", { action });
  }

  async function importTemporary() {
    if (importing) return;
    setImporting(true);
    setImportResult(null);
    try {
      const result = await bridge.call("import_current_temporary_file");
      setImportResult(importResultText(result.kind));
      if (
        result.kind === "imported" ||
        result.kind === "duplicate" ||
        result.kind === "savedPending"
      ) {
        invalidateLibrary();
      }
    } catch (error) {
      setImportResult(savedLibraryOperation(error)?.message ?? "导入失败");
    } finally {
      setImporting(false);
    }
  }

  const mode = modeFor(snapshot.mode);

  return (
    <footer
      className="playerbar"
      data-testid="playerbar"
      data-playing={snapshot.state === "playing"}
      // The bar always draws its four regions; this flag only marks the idle
      // player for the stylesheet (muted placeholder slot, disabled transport).
      data-empty={hasCurrent ? undefined : "true"}
    >
      <PlayerProgress duration={duration} disabled={!hasCurrent} />

      <div className="player-track-area">
        <div className="player-track">
          <div className="player-track-card">
            <div className="mini-cover-wrap">
              {artwork ? (
                <div className="mini-cover has-image" aria-hidden="true">
                  <img
                    loading="lazy"
                    decoding="async"
                    src={artwork}
                    alt=""
                    onError={() => setFailedCoverId(songId ?? coverKey)}
                  />
                </div>
              ) : (
                <span className="mini-cover mini-cover-fallback" aria-hidden="true">
                  <Icon name="note" />
                </span>
              )}
              <button
                type="button"
                className="mini-cover-overlay"
                aria-label={hasCurrent ? expandLabel : "当前没有播放歌曲"}
                aria-expanded={hasCurrent ? ui.immersiveOpen : undefined}
                disabled={!hasCurrent}
                onClick={toggleImmersive}
              >
                <Icon name={ui.immersiveOpen ? "chevronDown" : "chevronUp"} />
              </button>
            </div>
            <div className="player-track-text">
              <button
                type="button"
                className="player-track-title-btn"
                aria-label={hasCurrent ? expandLabel : "当前没有播放歌曲"}
                aria-expanded={hasCurrent ? ui.immersiveOpen : undefined}
                disabled={!hasCurrent}
                onClick={toggleImmersive}
                data-testid="now-playing-trigger"
              >
                <b>
                  {title ? (
                    title
                  ) : (
                    <span className="player-track-placeholder" aria-hidden="true">
                      —
                    </span>
                  )}
                </b>
              </button>
              <div className="player-track-sub">
                {detail?.artist && detail.artistKey && navigation ? (
                  <button
                    type="button"
                    className="player-track-artist-link"
                    aria-label={`查看歌手 ${detail.artist ?? ""}`}
                    title="查看歌手"
                    onClick={() => openArtist(detail.artistKey as string)}
                  >
                    {detail.artist}
                  </button>
                ) : artist ? (
                  <span className="player-track-artist-text">{artist}</span>
                ) : null}
              </div>
            </div>
          </div>
        </div>
        {isTemporary ? (
          importResult ? (
            <span className="player-import-result" data-testid="player-import-result">
              {importResult}
            </span>
          ) : (
            <button
              type="button"
              className="btn btn-sm player-import-button"
              aria-label="导入"
              aria-busy={importing}
              disabled={importing}
              onClick={() => void importTemporary()}
            >
              {importing ? "导入中…" : "导入"}
            </button>
          )
        ) : null}
      </div>

      <div className="controls">
        <div className="control-buttons">
          <button
            type="button"
            className={`control favorite${detail?.favorite ? " active" : ""}`}
            aria-label={detail?.favorite ? "取消喜欢当前歌曲" : "喜欢当前歌曲"}
            aria-pressed={detail?.favorite ?? false}
            disabled={snapshot.currentSongId === null || detail === null}
            onClick={() => {
              if (!snapshot.currentSongId || !detail) return;
              const songId = snapshot.currentSongId;
              void setSongFavorite({ id: songId, favorite: detail.favorite }, !detail.favorite, {
                root,
                onRecovered: () => invalidateLibrary(),
              });
            }}
            data-testid="player-favorite"
          >
            <Icon name="heart" filled={detail?.favorite ?? false} />
          </button>
          {/* Transport stays visible with an empty queue (the bar is persistent
              chrome) but is inert: there is no current entry to act on. Only an
              idle player is disabled — a live one keeps every control usable
              even while `song_detail` is still in flight. */}
          <button
            type="button"
            className="control"
            id="btn-prev"
            aria-label="上一首"
            disabled={!hasCurrent}
            onClick={() => command("previous")}
          >
            <Icon name="previous" />
          </button>
          <button
            type="button"
            className="control control-play"
            id="main-play"
            aria-label={snapshot.state === "playing" ? "暂停" : "播放"}
            disabled={!hasCurrent}
            onClick={() => command(snapshot.state === "playing" ? "pause" : "play")}
          >
            <Icon name={snapshot.state === "playing" ? "pause" : "play"} />
          </button>
          <button
            type="button"
            className="control"
            id="btn-next"
            aria-label="下一首"
            disabled={!hasCurrent}
            onClick={() => command("next")}
          >
            <Icon name="next" />
          </button>
          <button
            type="button"
            className="control"
            id="btn-mode"
            aria-label={mode.label}
            title={mode.label}
            aria-pressed={snapshot.mode !== "sequential"}
            data-mode={snapshot.mode}
            onClick={() => command(`mode:${mode.next}`)}
          >
            <Icon name={mode.icon} />
          </button>
        </div>
      </div>

      <div className="player-options">
        <div className="volume-control">
          <button
            type="button"
            className={`icon-btn volume-button${snapshot.muted ? " is-muted" : ""}`}
            aria-label={snapshot.muted ? "取消静音" : "静音"}
            title={snapshot.muted ? "取消静音" : "静音"}
            aria-pressed={snapshot.muted}
            onClick={() => bridge.fireAndForget("toggle_mute")}
          >
            <Icon name={snapshot.muted ? "volumeMuted" : "volume"} />
          </button>
          <div
            className="volume-line"
            style={{ "--volume": `${Math.round(snapshot.volume * 100)}%` } as CSSProperties}
          >
            <div className="volume-track" aria-hidden="true">
              <div className="volume-fill" style={{ width: "var(--volume)" }} />
            </div>
            <div className="volume-thumb" aria-hidden="true" style={{ left: "var(--volume)" }} />
            <input
              className="volume"
              type="range"
              role="slider"
              aria-label="音量"
              aria-valuetext={`音量 ${Math.round(snapshot.volume * 100)}%`}
              min={0}
              max={1}
              step={0.05}
              value={snapshot.volume}
              onChange={(event) =>
                bridge.fireAndForget("set_volume", { volume: Number(event.target.value) })
              }
            />
          </div>
        </div>
        <div className="options-divider" aria-hidden="true" />
        <EffectsTrigger />
        <button
          type="button"
          className="icon-btn"
          id="btn-queue"
          title="播放队列"
          aria-label={ui.queueOpen ? "隐藏播放队列" : "显示播放队列"}
          aria-expanded={ui.queueOpen}
          onClick={() => playerStore.setQueueOpen(!ui.queueOpen)}
          data-testid="queue-trigger"
          ref={queueTriggerRef}
        >
          <Icon name="queue" />
        </button>
      </div>

      {/* Screen-reader status line (task 11.8) — announces playback state plus
          the current song/mode/mute so assistive technology reflects the live
          media state without tabbing through every control. */}
      <span className="sr-only" aria-live="polite" data-testid="player-status-text">
        {buildStatusText(snapshot)}
      </span>
    </footer>
  );
}

function importResultText(kind: string): string {
  switch (kind) {
    case "imported":
      return "已导入到音乐库";
    case "savedPending":
      return "音乐已保存，等待恢复；无需重新导入";
    case "duplicate":
      return "音乐库已有相同歌曲";
    case "skipped":
      return "不支持的格式，未导入";
    case "libraryUnavailable":
      return "音乐库不可用";
    default:
      return "导入失败";
  }
}

function buildStatusText(snapshot: ReturnType<typeof usePlayerSnapshot>): string {
  const stateText =
    snapshot.state === "playing"
      ? "正在播放"
      : snapshot.state === "paused"
        ? "已暂停"
        : snapshot.state === "loading"
          ? "加载中"
          : "已停止";
  const parts = [stateText];
  if (snapshot.currentTitle) parts.push(snapshot.currentTitle);
  parts.push(modeFor(snapshot.mode).label + (snapshot.muted ? "，静音" : ""));
  return parts.join("，");
}
