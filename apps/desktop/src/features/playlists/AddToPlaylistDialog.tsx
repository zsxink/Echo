/**
 * 添加到歌单选择器 (task 10.9) — the prototype's `.playlist-picker-dialog`.
 *
 * Reproduces the prototype's panel exactly: `.playlist-picker-head` title,
 * `.playlist-picker-sub` ("将「歌曲」添加到："), a scrollable
 * `.playlist-picker-list` of `.playlist-picker-option` rows (cover + name +
 * member count + the round `.playlist-picker-check`), and a footer with
 * `.playlist-picker-new` + 取消 / 确认.
 *
 * The commit sends **one** `add_to_playlists(song, targets)` mutation so a user
 * adding a song to several playlists cannot half-succeed; duplicate membership is
 * idempotent server-side (task 6.6). Cancel never mutates.
 *
 * Single-song sessions preselect authoritative memberships as read-only rows
 * and submit only new choices. Batch sessions stay unselected because a shared
 * checkbox cannot express each song's different memberships; the operation
 * remains additive and duplicate-safe.
 */

import { useEffect, useRef, useState } from "react";

import { bridge } from "../../bridge";
import { OverlayTier, useFocusTrap, useOverlay } from "../../app/overlays";
import { Icon } from "../../app/Icon";
import { notify } from "../../app/toast";
import type { PlaylistView, SongView } from "../../ipc/ipc-types.generated";
import {
  coverClass,
  formatBatchResult,
  pendingBatchItems,
  retrySavedOperations,
  runAddToPlaylistsBatch,
} from "../library";
import { PlaylistNameDialog } from "./PlaylistNameDialog";

export interface AddToPlaylistDialogProps {
  /** Backward-compatible single-song entry point. */
  readonly songId?: string;
  /** Batch entry point; ids are submitted in display order. */
  readonly songIds?: readonly string[];
  /** Optional authoritative views for batch eligibility and result details. */
  readonly songs?: readonly SongView[];
  /** Shown in the picker's sub line; the song's display title. */
  readonly songTitle?: string;
  /** The active root is required if the picker creates a playlist inline. */
  readonly root?: string;
  /** Effective library write capability, including the startup recovery gate. */
  readonly readOnly?: boolean;
  readonly onClose: () => void;
  readonly onDone: () => void;
}

export function AddToPlaylistDialog({
  songId,
  songIds,
  songs,
  songTitle,
  root,
  readOnly = false,
  onClose,
  onDone,
}: AddToPlaylistDialogProps) {
  const selectedSongIds = songs?.map((song) => song.id) ?? songIds ?? (songId ? [songId] : []);
  const singleSongId = selectedSongIds.length === 1 ? selectedSongIds[0] : undefined;
  const [playlists, setPlaylists] = useState<readonly PlaylistView[]>([]);
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const [existingMemberships, setExistingMemberships] = useState<ReadonlySet<string>>(new Set());
  const [membershipStatus, setMembershipStatus] = useState<"loading" | "loaded" | "failed">(
    singleSongId ? "loading" : "loaded",
  );
  const [error, setError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const dialogRef = useRef<HTMLElement>(null);
  // Keep the picker registered while its create dialog is open. Disabling it
  // would run the picker's focus-restoration cleanup after the child attempts
  // to focus its input, stealing focus and breaking CJK IME composition.
  // The child is a higher-priority BlockingDialog, so Escape still dismisses
  // it first; only the underlying picker trap is paused.
  useOverlay({ tier: OverlayTier.Picker, onClose, containerRef: dialogRef });
  useFocusTrap(dialogRef, !creating);

  useEffect(() => {
    let cancelled = false;
    void bridge
      .call("playlists")
      .then((value: unknown) => {
        if (!cancelled) setPlaylists(value as PlaylistView[]);
      })
      .catch(() => {
        if (!cancelled) setError("无法加载歌单");
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    setSelected(new Set());
    setExistingMemberships(new Set());
    if (!singleSongId) {
      setMembershipStatus("loaded");
      return () => {
        cancelled = true;
      };
    }
    setMembershipStatus("loading");
    void bridge
      .call("playlists_for_song", { song: singleSongId })
      .then((ids) => {
        if (cancelled) return;
        setExistingMemberships(new Set(ids));
        setMembershipStatus("loaded");
      })
      .catch(() => {
        if (cancelled) return;
        setMembershipStatus("failed");
      });
    return () => {
      cancelled = true;
    };
  }, [singleSongId]);

  function toggle(id: string) {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  }

  async function confirm() {
    if (selectedSongIds.length === 0 || membershipStatus === "loading") {
      return;
    }
    const targets = Array.from(selected).filter((id) => !existingMemberships.has(id));
    if (targets.length === 0 && existingMemberships.size > 0 && selectedSongIds.length === 1) {
      setError(null);
      onClose();
      return;
    }
    if (targets.length === 0) {
      setError("请至少选择一个歌单");
      return;
    }
    setError(null);
    try {
      const operationSongs =
        songs ??
        selectedSongIds.map((id): SongView => ({
          id,
          favorite: false,
          playCount: 0,
          availability: "available",
          relativePath: "",
        }));
      const result = await runAddToPlaylistsBatch(operationSongs, targets);
      if (result.failed > 0) {
        setError(
          selectedSongIds.length === 1
            ? "添加失败，请重试"
            : `部分歌曲添加失败（${formatBatchResult(result)}）`,
        );
        return;
      }
      // 已保存待更新 is not a failure: the membership is in the library, only
      // the view lags. Say so, keep the retry tied to the committed identities,
      // and still finish the flow (spec: 单项已保存待投影不得计为失败).
      const pendingIds = pendingBatchItems(result).flatMap((item) =>
        item.operationId ? [item.operationId] : [],
      );
      if (pendingIds.length > 0 && root) {
        notify({
          message: `已保存到音乐库，${pendingIds.length} 项等待更新视图。`,
          actionLabel: "恢复",
          onAction: () => void retrySavedOperations(root, pendingIds, onDone),
        });
      } else if (result.skipped > 0 || selectedSongIds.length > 1) {
        notify(`添加到歌单：${formatBatchResult(result)}`);
      }
      if (result.succeeded > 0 || result.skipped > 0 || result.pending > 0) {
        onDone();
        onClose();
      }
    } catch {
      setError("添加失败，请重试");
    }
  }

  return (
    <>
      <section
        className="modal-layer picker-layer"
        data-testid="add-to-playlist-dialog"
        ref={dialogRef}
      >
        <div
          className="submodal-panel modal-pop"
          role="dialog"
          aria-modal="true"
          aria-labelledby="playlist-picker-title"
          aria-describedby="playlist-picker-sub"
        >
          <div className="submodal-head">
            <div className="submodal-title-block">
              <div className="submodal-title-line">
                <h2 id="playlist-picker-title">添加到歌单</h2>
              </div>
              <p className="submodal-sub" id="playlist-picker-sub">
                {selectedSongIds.length === 1
                  ? `将「${songTitle ?? "歌曲"}」添加到：`
                  : `将已选 ${selectedSongIds.length} 首歌曲添加到：`}
              </p>
            </div>
          </div>
          <div className="submodal-body">
            <div
              className="playlist-picker-list"
              role="listbox"
              aria-label="选择歌单"
              aria-multiselectable="true"
              tabIndex={0}
            >
              {playlists.length === 0 && error !== "无法加载歌单" ? (
                <div className="playlist-picker-empty">
                  <p>还没有歌单，先创建一个吧。</p>
                </div>
              ) : (
                playlists.map((playlist) => {
                  const alreadyMember = existingMemberships.has(playlist.id);
                  const added = alreadyMember || selected.has(playlist.id);
                  return (
                    <button
                      key={playlist.id}
                      type="button"
                      role="option"
                      aria-selected={added}
                      aria-label={`${playlist.name}${alreadyMember ? "，已在其中" : ""}`}
                      aria-disabled={readOnly || alreadyMember}
                      disabled={readOnly || alreadyMember}
                      className={`playlist-option${added ? " added" : ""}${alreadyMember ? " existing-membership" : ""}`}
                      onClick={() => {
                        if (alreadyMember) return;
                        toggle(playlist.id);
                        setError(null);
                      }}
                    >
                      <span
                        className={`cover playlist-option-cover ${coverClass(playlist.id)}${playlist.coverKey ? " has-image" : ""}`}
                        aria-hidden="true"
                      >
                        {playlist.coverKey ? (
                          <img
                            loading="lazy"
                            decoding="async"
                            src={bridge.assetUrl(playlist.coverKey, "list")}
                            alt=""
                          />
                        ) : null}
                      </span>
                      <span>
                        <b>{playlist.name}</b>
                        <small>
                          {alreadyMember ? "已在其中" : `${playlist.memberCount} 首歌曲`}
                        </small>
                      </span>
                      {added ? (
                        <Icon name="checkCircle" />
                      ) : (
                        <span className="playlist-option-unchecked" aria-hidden="true" />
                      )}
                    </button>
                  );
                })
              )}
            </div>

            {membershipStatus === "loading" ? (
              <p className="playlist-picker-membership-notice" role="status">
                正在读取歌曲的歌单归属…
              </p>
            ) : null}
            {membershipStatus === "failed" ? (
              <p className="playlist-picker-membership-notice warning" role="status">
                无法读取当前归属；仍可继续添加。
              </p>
            ) : null}
            {selectedSongIds.length > 1 ? (
              <p className="playlist-picker-membership-notice" role="status">
                所选歌单将应用于全部 {selectedSongIds.length} 首歌曲；已有成员保持不变。
              </p>
            ) : null}

            {error ? (
              <p className="playlist-name-error" role="alert">
                {error}
              </p>
            ) : null}
          </div>
          <div className="submodal-foot">
            <button
              type="button"
              className="btn"
              disabled={readOnly}
              title={readOnly ? "当前音乐库为只读状态" : undefined}
              onClick={() => setCreating(true)}
              data-testid="playlist-picker-new"
            >
              <Icon name="plus" />
              新建歌单
            </button>
            <div className="submodal-foot-actions">
              <button type="button" className="btn" onClick={onClose}>
                取消
              </button>
              <button
                type="button"
                className="btn btn-primary"
                disabled={readOnly || membershipStatus === "loading"}
                onClick={() => void confirm()}
              >
                确认
              </button>
            </div>
          </div>
        </div>
      </section>

      {creating ? (
        <PlaylistNameDialog
          mode="create"
          root={root}
          existingNames={playlists.map((playlist) => playlist.name)}
          onClose={() => setCreating(false)}
          onDone={(name, createdId) => {
            // The create command returns the authoritative id. Keep the picker
            // mounted, refresh its list, and select that id so confirmation can
            // immediately add the original song without making the user find it
            // again. A re-read also supplies the updated sidebar count upstream.
            void bridge
              .call("playlists")
              .then((value: unknown) => {
                setPlaylists(value as PlaylistView[]);
                if (createdId) {
                  setSelected((previous) => new Set(previous).add(createdId));
                }
              })
              .catch(() => setError("歌单已创建，但列表刷新失败，请重试"));
            setCreating(false);
            setError(createdId ? null : `已创建歌单「${name}」，请选择它`);
          }}
        />
      ) : null}
    </>
  );
}
