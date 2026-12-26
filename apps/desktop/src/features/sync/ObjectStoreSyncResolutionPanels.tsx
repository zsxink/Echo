import { useEffect, useRef, useState } from "react";

import type {
  ObjectStoreDeletionDecisionDto,
  ObjectStoreDeletionReviewDto,
  ObjectStoreDeletionReviewsDto,
  ObjectStoreIdentityChoiceDto,
  ObjectStoreIdentityConflictsDto,
  ObjectStorePlaylistConflictsDto,
  ObjectStorePriorWriterDecisionDto,
  ObjectStorePriorWritersDto,
} from "../../ipc/ipc-types.generated";
import type { ObjectStoreSyncAdapter } from "./objectStoreSyncAdapter";
import {
  actionOutcomeText,
  formatTimestamp,
  mappingStatusText,
  messageText,
  objectStoreSyncErrorText,
} from "./objectStoreSyncText";

function keyOrFallback(key: string, fallback: string): string {
  return messageText(key) ?? fallback;
}

interface IdentityDraft {
  readonly kind: "accept" | "select" | "acknowledge";
  readonly sharedSongId: string;
}

function initialDraft(item: ObjectStoreIdentityConflictsDto["items"][number]): IdentityDraft {
  const suggested = item.suggestedSharedId ?? item.candidates[0]?.sharedSongId ?? "";
  if (item.suggestedSharedId !== null) {
    return { kind: "accept", sharedSongId: suggested };
  }
  return { kind: "acknowledge", sharedSongId: suggested };
}

export function ObjectStoreIdentityPanel({
  adapter,
}: {
  readonly adapter: ObjectStoreSyncAdapter;
}) {
  const [data, setData] = useState<ObjectStoreIdentityConflictsDto | null>(null);
  const [drafts, setDrafts] = useState<Readonly<Record<string, IdentityDraft>>>({});
  const [busy, setBusy] = useState<"load" | "resolve" | null>(null);
  const [remaining, setRemaining] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const requestRef = useRef(0);

  useEffect(
    () => () => {
      requestRef.current += 1;
    },
    [],
  );

  async function load() {
    const id = ++requestRef.current;
    setBusy("load");
    setError(null);
    setNotice(null);
    setRemaining(null);
    try {
      const next = await adapter.identityConflicts();
      if (id !== requestRef.current) return;
      setData(next);
      const initial: Record<string, IdentityDraft> = {};
      for (const item of next.items) initial[item.localSongId] = initialDraft(item);
      setDrafts(initial);
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  function setDraft(localSongId: string, draft: IdentityDraft) {
    setDrafts((current) => ({ ...current, [localSongId]: draft }));
  }

  async function submit() {
    if (!data || data.items.length === 0) return;
    const choices: ObjectStoreIdentityChoiceDto[] = data.items.map((item) => {
      const draft = drafts[item.localSongId] ?? initialDraft(item);
      if (draft.kind === "select") {
        return {
          kind: "select",
          localSongId: item.localSongId,
          sharedSongId: draft.sharedSongId,
        };
      }
      if (draft.kind === "accept") {
        return {
          kind: "accept",
          localSongId: item.localSongId,
          sharedSongId: draft.sharedSongId || null,
        };
      }
      return { kind: "acknowledge", localSongId: item.localSongId };
    });
    const id = ++requestRef.current;
    setBusy("resolve");
    setError(null);
    setNotice(null);
    try {
      const result = await adapter.identityResolve(data.previewId, choices);
      if (id !== requestRef.current) return;
      setRemaining(result.remaining);
      setNotice(
        `${actionOutcomeText(result.outcome)} 已处理 ${result.resolved} 项，剩余 ${result.remaining} 项。`,
      );
      if (result.remaining === 0) setData({ ...data, items: [] });
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  return (
    <section
      className="settings-section object-store-panel"
      aria-labelledby="object-store-identity-title"
    >
      <header className="settings-section-head">
        <h3 id="object-store-identity-title">映射歧义</h3>
        <p>列出同摘要多候选、来源不可信或等待首发完成的映射；确认前不会合并歌曲身份。</p>
      </header>
      <div className="setting-choices">
        <button
          type="button"
          className="btn"
          onClick={() => void load()}
          disabled={busy !== null}
          data-testid="object-store-identity-load"
        >
          {busy === "load" ? "正在读取…" : data ? "刷新映射歧义" : "查看映射歧义"}
        </button>
        {data && data.items.length > 0 ? (
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => void submit()}
            disabled={busy !== null}
            data-testid="object-store-identity-submit"
          >
            {busy === "resolve" ? "正在提交…" : "确认提交映射"}
          </button>
        ) : null}
      </div>
      {error ? (
        <p className="settings-note" role="alert" data-testid="object-store-identity-error">
          {error}
        </p>
      ) : null}
      {notice ? (
        <p className="settings-note" role="status" data-testid="object-store-identity-notice">
          {notice}
        </p>
      ) : null}
      {data ? (
        <div data-testid="object-store-identity">
          <p className="setting-help">
            {keyOrFallback(data.messageKey, "请核对映射候选。")} 共 {data.totalSongs} 首歌曲
            {data.complete ? "" : "（首发尚未完成，映射仅作候选）"}
            {remaining === null ? "" : ` · 剩余 ${remaining} 项`}
          </p>
          {data.items.length === 0 ? (
            <p className="setting-help">当前没有映射歧义。</p>
          ) : (
            <ul className="object-store-list">
              {data.items.map((item) => {
                const draft = drafts[item.localSongId] ?? initialDraft(item);
                const selectable = item.candidates.length > 0;
                return (
                  <li key={item.localSongId} data-testid="object-store-identity-item">
                    <strong>
                      {item.title ?? "未命名歌曲"} · {mappingStatusText(item.status)}
                    </strong>
                    <span className="setting-help">本机歌曲 {item.localSongId}</span>
                    {item.digest ? (
                      <span className="setting-help">
                        摘要 <span className="object-store-mono">{item.digest}</span>
                      </span>
                    ) : null}
                    {item.candidates.length > 0 ? (
                      <span className="setting-help">
                        候选：
                        {item.candidates
                          .map(
                            (candidate) =>
                              `${candidate.sharedSongId}${candidate.title ? `（${candidate.title}）` : ""}${candidate.existsLocally ? " · 本机已有" : ""}`,
                          )
                          .join("、")}
                      </span>
                    ) : null}
                    <div
                      className="setting-choices"
                      role="radiogroup"
                      aria-label={`映射选择 ${item.localSongId}`}
                    >
                      <label className="setting-choice">
                        <input
                          type="radio"
                          name={`identity-${item.localSongId}`}
                          checked={draft.kind === "acknowledge"}
                          onChange={() =>
                            setDraft(item.localSongId, { ...draft, kind: "acknowledge" })
                          }
                        />
                        保留待处理
                      </label>
                      {item.suggestedSharedId !== null ? (
                        <label className="setting-choice">
                          <input
                            type="radio"
                            name={`identity-${item.localSongId}`}
                            checked={draft.kind === "accept"}
                            onChange={() =>
                              setDraft(item.localSongId, {
                                kind: "accept",
                                sharedSongId: item.suggestedSharedId ?? draft.sharedSongId,
                              })
                            }
                          />
                          接受唯一匹配
                        </label>
                      ) : null}
                      <label className="setting-choice">
                        <input
                          type="radio"
                          name={`identity-${item.localSongId}`}
                          checked={draft.kind === "select"}
                          disabled={!selectable}
                          onChange={() => setDraft(item.localSongId, { ...draft, kind: "select" })}
                        />
                        选择候选
                      </label>
                      {selectable ? (
                        <select
                          aria-label={`候选 ${item.localSongId}`}
                          value={draft.sharedSongId}
                          disabled={draft.kind !== "select" || busy !== null}
                          onChange={(event) =>
                            setDraft(item.localSongId, {
                              kind: "select",
                              sharedSongId: event.target.value,
                            })
                          }
                        >
                          {item.candidates.map((candidate) => (
                            <option key={candidate.sharedSongId} value={candidate.sharedSongId}>
                              {candidate.title ?? candidate.sharedSongId}
                              {candidate.existsLocally ? "（本机已有）" : ""}
                            </option>
                          ))}
                        </select>
                      ) : null}
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      ) : null}
    </section>
  );
}

export function ObjectStorePlaylistPanel({
  adapter,
}: {
  readonly adapter: ObjectStoreSyncAdapter;
}) {
  const [data, setData] = useState<ObjectStorePlaylistConflictsDto | null>(null);
  const [names, setNames] = useState<Readonly<Record<string, string>>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const requestRef = useRef(0);

  useEffect(
    () => () => {
      requestRef.current += 1;
    },
    [],
  );

  async function load() {
    const id = ++requestRef.current;
    setBusy("load");
    setError(null);
    setNotice(null);
    try {
      const next = await adapter.playlistConflicts();
      if (id !== requestRef.current) return;
      setData(next);
      const initial: Record<string, string> = {};
      for (const conflict of next.conflicts) {
        initial[conflict.playlistId] = conflict.suggestedName ?? "";
      }
      setNames(initial);
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  async function rename(playlistId: string) {
    const name = (names[playlistId] ?? "").trim();
    if (name === "") {
      setError("请输入新的本地歌单名称。");
      return;
    }
    const id = ++requestRef.current;
    setBusy(playlistId);
    setError(null);
    setNotice(null);
    try {
      const result = await adapter.playlistRename(playlistId, name);
      if (id !== requestRef.current) return;
      setNotice(`${actionOutcomeText(result.outcome)} 剩余 ${result.remaining} 项。`);
      setData((current) => {
        if (!current) return current;
        const conflicts = current.conflicts
          .map((conflict) =>
            conflict.playlistId === playlistId
              ? {
                  ...conflict,
                  localName: result.appliedName ?? name,
                  suggestedName: null,
                }
              : conflict,
          )
          .filter((conflict) => conflict.playlistId !== playlistId || result.remaining > 0);
        return { ...current, conflicts };
      });
      setNames((current) => ({ ...current, [playlistId]: result.appliedName ?? name }));
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  return (
    <section
      className="settings-section object-store-panel"
      aria-labelledby="object-store-playlist-title"
    >
      <header className="settings-section-head">
        <h3 id="object-store-playlist-title">歌单重名</h3>
        <p>同时展示两端的歌单定义、封面、成员和冲突名称；只允许重命名本地歌单，不覆盖、不合并。</p>
      </header>
      <div className="setting-choices">
        <button
          type="button"
          className="btn"
          onClick={() => void load()}
          disabled={busy !== null}
          data-testid="object-store-playlist-load"
        >
          {busy === "load" ? "正在读取…" : data ? "刷新歌单重名" : "查看歌单重名"}
        </button>
      </div>
      {error ? (
        <p className="settings-note" role="alert" data-testid="object-store-playlist-error">
          {error}
        </p>
      ) : null}
      {notice ? (
        <p className="settings-note" role="status" data-testid="object-store-playlist-notice">
          {notice}
        </p>
      ) : null}
      {data ? (
        <div data-testid="object-store-playlist">
          <p className="setting-help">
            {keyOrFallback(data.messageKey, "同名歌单需要重命名本地歌单后才能继续。")}
          </p>
          {data.conflicts.length === 0 ? (
            <p className="setting-help">当前没有歌单重名冲突。</p>
          ) : (
            <ul className="object-store-list">
              {data.conflicts.map((conflict) => (
                <li key={conflict.playlistId} data-testid="object-store-playlist-item">
                  <strong>冲突名称：{conflict.waitingName}</strong>
                  <div className="object-store-two-col">
                    <div>
                      <strong>远端等待定义</strong>
                      <span>名称：{conflict.waitingName}</span>
                      <span className="setting-help">
                        创建时间：{formatTimestamp(conflict.waitingCreatedAt)}
                      </span>
                      <span className="setting-help">
                        封面：{conflict.waitingCoverDigest ?? "无"}
                      </span>
                      <span className="setting-help">
                        成员：{conflict.waitingMemberCount} 首；延后 {conflict.deferredMemberCount}
                        ；隐藏 {conflict.hiddenMemberCount}
                      </span>
                    </div>
                    <div>
                      <strong>本机定义</strong>
                      <span>名称：{conflict.localName ?? "（已删除或不可用）"}</span>
                      <span className="setting-help">
                        歌单 ID：{conflict.localPlaylistId ?? "无"}
                      </span>
                      <span className="setting-help">
                        创建时间：{formatTimestamp(conflict.localCreatedAt)}
                      </span>
                      <span className="setting-help">
                        封面：{conflict.localCoverDigest ?? "无"}
                      </span>
                    </div>
                  </div>
                  <p className="setting-help">
                    {keyOrFallback(conflict.messageKey, conflict.reason)}
                  </p>
                  <div className="setting-row object-store-form-row">
                    <label
                      className="storage-value"
                      htmlFor={`playlist-rename-${conflict.playlistId}`}
                    >
                      <strong>新的本地歌单名称</strong>
                      <input
                        id={`playlist-rename-${conflict.playlistId}`}
                        type="text"
                        value={names[conflict.playlistId] ?? ""}
                        onChange={(event) =>
                          setNames((current) => ({
                            ...current,
                            [conflict.playlistId]: event.target.value,
                          }))
                        }
                        disabled={busy !== null}
                        placeholder={conflict.suggestedName ?? "输入新的本地名称"}
                      />
                    </label>
                    <button
                      type="button"
                      className="btn"
                      onClick={() => void rename(conflict.playlistId)}
                      disabled={busy !== null}
                      data-testid="object-store-playlist-rename"
                    >
                      {busy === conflict.playlistId ? "正在重命名…" : "重命名本地歌单"}
                    </button>
                  </div>
                  <p className="setting-help">
                    不会覆盖、合并或删除任一歌单；仅重命名本机歌单后按本机规则重新分配位置。
                  </p>
                </li>
              ))}
            </ul>
          )}
        </div>
      ) : null}
    </section>
  );
}

function RecordSummaryList({
  title,
  records,
}: {
  readonly title: string;
  readonly records: ObjectStoreDeletionReviewDto["observed"];
}) {
  return (
    <div>
      <strong>{title}</strong>
      {records.length === 0 ? (
        <span className="setting-help">无</span>
      ) : (
        <ul className="object-store-list">
          {records.map((record) => (
            <li key={`${record.kind}-${record.objectId}`}>
              <span>
                {record.label}（{record.kind} · {record.objectId}）
              </span>
              {record.detail ? <span className="setting-help">{record.detail}</span> : null}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

export function ObjectStoreDeletionPanel({
  adapter,
  onRefreshStatus,
}: {
  readonly adapter: ObjectStoreSyncAdapter;
  readonly onRefreshStatus: () => void;
}) {
  const [data, setData] = useState<ObjectStoreDeletionReviewsDto | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const requestRef = useRef(0);

  useEffect(
    () => () => {
      requestRef.current += 1;
    },
    [],
  );

  async function load() {
    const id = ++requestRef.current;
    setBusy("load");
    setError(null);
    setNotice(null);
    try {
      const next = await adapter.deletionReviews();
      if (id !== requestRef.current) return;
      setData(next);
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  async function resolve(reviewId: string, decision: ObjectStoreDeletionDecisionDto) {
    if (decision === "publish_delete") {
      const confirmed = window.confirm(
        "确认删除最新展示的整组内容？目标、受影响的关系墓碑和资源引用变化会在同一根生效，歌单删除不会触碰歌曲本身。",
      );
      if (!confirmed) return;
    }
    const id = ++requestRef.current;
    setBusy(`${reviewId}:${decision}`);
    setError(null);
    setNotice(null);
    try {
      const result = await adapter.deletionResolve(reviewId, decision);
      if (id !== requestRef.current) return;
      setNotice(actionOutcomeText(result.outcome));
      setData((current) => {
        if (!current) return current;
        if (result.review) {
          const exists = current.reviews.some(
            (review) => review.reviewId === result.review?.reviewId,
          );
          return {
            ...current,
            reviews: exists
              ? current.reviews.map((review) =>
                  review.reviewId === result.review?.reviewId ? (result.review ?? review) : review,
                )
              : [...current.reviews, result.review],
          };
        }
        if (result.outcome.kind === "completed" || result.outcome.kind === "cancelled") {
          return {
            ...current,
            reviews: current.reviews.filter((review) => review.reviewId !== reviewId),
          };
        }
        return current;
      });
      onRefreshStatus();
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  return (
    <section
      className="settings-section object-store-panel"
      aria-labelledby="object-store-deletion-title"
    >
      <header className="settings-section-head">
        <h3 id="object-store-deletion-title">删除范围变化</h3>
        <p>
          核对删除期间新增的依赖和最新内容；可保留远端内容或确认删除最新整组，范围变化时须重新确认。
        </p>
      </header>
      <div className="setting-choices">
        <button
          type="button"
          className="btn"
          onClick={() => void load()}
          disabled={busy !== null}
          data-testid="object-store-deletion-load"
        >
          {busy === "load" ? "正在读取…" : data ? "刷新删除范围" : "查看删除范围变化"}
        </button>
      </div>
      {error ? (
        <p className="settings-note" role="alert" data-testid="object-store-deletion-error">
          {error}
        </p>
      ) : null}
      {notice ? (
        <p className="settings-note" role="status" data-testid="object-store-deletion-notice">
          {notice}
        </p>
      ) : null}
      {data ? (
        <div data-testid="object-store-deletion">
          <p className="setting-help">{keyOrFallback(data.messageKey, "请核对删除影响范围。")}</p>
          {data.reviews.length === 0 ? (
            <p className="setting-help">当前没有删除范围变化。</p>
          ) : (
            <ul className="object-store-list">
              {data.reviews.map((review) => (
                <li key={review.reviewId} data-testid="object-store-deletion-item">
                  <strong>
                    {review.keyKind} · {review.localId}
                    {review.sharedId ? ` ↔ ${review.sharedId}` : ""} · {review.state}
                  </strong>
                  <span className="setting-help">
                    {keyOrFallback(review.messageKey, "删除范围已变化。")}
                    {review.changed ? ` 变化 ${review.changedCount} 项，需要重新确认。` : ""}
                  </span>
                  <div className="object-store-two-col">
                    <RecordSummaryList title="已观察依赖" records={review.observed} />
                    <RecordSummaryList title="最新内容" records={review.current} />
                  </div>
                  <div className="setting-choices">
                    <button
                      type="button"
                      className="btn"
                      disabled={busy !== null}
                      onClick={() => void resolve(review.reviewId, "keep_remote")}
                      data-testid="object-store-deletion-keep"
                    >
                      {busy === `${review.reviewId}:keep_remote` ? "正在保留…" : "保留远端内容"}
                    </button>
                    <button
                      type="button"
                      className="btn"
                      disabled={busy !== null}
                      onClick={() => void resolve(review.reviewId, "publish_delete")}
                      data-testid="object-store-deletion-delete"
                    >
                      {busy === `${review.reviewId}:publish_delete`
                        ? "正在确认…"
                        : "确认删除最新整组"}
                    </button>
                    <button
                      type="button"
                      className="btn"
                      disabled={busy !== null}
                      onClick={() => void resolve(review.reviewId, "undo")}
                      data-testid="object-store-deletion-undo"
                    >
                      {busy === `${review.reviewId}:undo` ? "正在撤销…" : "撤销删除"}
                    </button>
                    <button
                      type="button"
                      className="btn"
                      disabled={busy !== null || !review.changed}
                      onClick={() => void resolve(review.reviewId, "reconfirm")}
                      data-testid="object-store-deletion-reconfirm"
                    >
                      {busy === `${review.reviewId}:reconfirm`
                        ? "正在重新确认…"
                        : "重新确认最新范围"}
                    </button>
                  </div>
                </li>
              ))}
            </ul>
          )}
        </div>
      ) : null}
    </section>
  );
}

export function ObjectStorePriorWritersPanel({
  adapter,
  onRefreshStatus,
}: {
  readonly adapter: ObjectStoreSyncAdapter;
  readonly onRefreshStatus: () => void;
}) {
  const [data, setData] = useState<ObjectStorePriorWritersDto | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const requestRef = useRef(0);

  useEffect(
    () => () => {
      requestRef.current += 1;
    },
    [],
  );

  async function load() {
    const id = ++requestRef.current;
    setBusy("load");
    setError(null);
    setNotice(null);
    try {
      const next = await adapter.priorWriters();
      if (id !== requestRef.current) return;
      setData(next);
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  async function resolve(writerId: string, decision: ObjectStorePriorWriterDecisionDto) {
    if (decision === "submit_new_edit") {
      const confirmed = window.confirm(
        "基于最新值明确提交一条新的编辑？旧批次不会自动重放，成员和统计不会重复累加。",
      );
      if (!confirmed) return;
    }
    const id = ++requestRef.current;
    setBusy(`${writerId}:${decision}`);
    setError(null);
    setNotice(null);
    try {
      const result = await adapter.priorWriterResolve(writerId, decision);
      if (id !== requestRef.current) return;
      setNotice(actionOutcomeText(result.outcome));
      setData((current) =>
        current
          ? {
              ...current,
              writers: current.writers.map((writer) =>
                writer.writerId === writerId
                  ? { ...writer, accepted: result.accepted || writer.accepted }
                  : writer,
              ),
            }
          : current,
      );
      onRefreshStatus();
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  return (
    <section
      className="settings-section object-store-panel"
      aria-labelledby="object-store-prior-title"
    >
      <header className="settings-section-head">
        <h3 id="object-store-prior-title">旧副本待办</h3>
        <p>
          列出无法证明终态的旧批次、意图及与最新值的差异；可接受当前结果或明确提交新编辑，不会自动重放。
        </p>
      </header>
      <div className="setting-choices">
        <button
          type="button"
          className="btn"
          onClick={() => void load()}
          disabled={busy !== null}
          data-testid="object-store-prior-load"
        >
          {busy === "load" ? "正在读取…" : data ? "刷新旧副本待办" : "查看旧副本待办"}
        </button>
      </div>
      {error ? (
        <p className="settings-note" role="alert" data-testid="object-store-prior-error">
          {error}
        </p>
      ) : null}
      {notice ? (
        <p className="settings-note" role="status" data-testid="object-store-prior-notice">
          {notice}
        </p>
      ) : null}
      {data ? (
        <div data-testid="object-store-prior">
          <p className="setting-help">{keyOrFallback(data.messageKey, "旧待办不会自动重发。")}</p>
          {data.writers.length === 0 ? (
            <p className="setting-help">当前没有旧副本待办。</p>
          ) : (
            <ul className="object-store-list">
              {data.writers.map((writer) => (
                <li key={writer.writerId} data-testid="object-store-prior-item">
                  <strong>
                    写入者 {writer.writerId} · {writer.accepted ? "已接受当前结果" : "待处理"}
                  </strong>
                  <span className="setting-help">
                    {keyOrFallback(writer.messageKey, "无法证明旧批次终态，请核对最新差异。")}
                  </span>
                  <span className="setting-help">
                    待处理操作 {writer.retainedPendingOperations} 项 · 冻结批次{" "}
                    {writer.frozenBatchId === null ? "无" : writer.frozenBatchId} · 终态{" "}
                    {writer.terminal
                      ? `${writer.terminal.result}（批次 ${writer.terminal.batchId}，结果版本 ${writer.terminal.resultVersion}）`
                      : "不可证明"}
                    {writer.pending ? " · 仍待核对" : ""}
                  </span>
                  {writer.differences.length > 0 ? (
                    <ul className="object-store-list">
                      {writer.differences.map((difference, index) => (
                        <li key={`${difference.kind}-${difference.objectId ?? index}`}>
                          <span>
                            {difference.kind}
                            {difference.objectId ? ` · ${difference.objectId}` : ""}：
                            {difference.summary}
                          </span>
                          {difference.localValue || difference.remoteValue ? (
                            <span className="setting-help">
                              本机：{difference.localValue ?? "无"} · 远端：
                              {difference.remoteValue ?? "无"}
                            </span>
                          ) : null}
                          {difference.detail ? (
                            <span className="setting-help">{difference.detail}</span>
                          ) : null}
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <span className="setting-help">没有可展示的差异摘要。</span>
                  )}
                  <div className="setting-choices">
                    <button
                      type="button"
                      className="btn"
                      disabled={busy !== null || writer.accepted}
                      onClick={() => void resolve(writer.writerId, "accept_current")}
                      data-testid="object-store-prior-accept"
                    >
                      {busy === `${writer.writerId}:accept_current` ? "正在接受…" : "接受当前结果"}
                    </button>
                    <button
                      type="button"
                      className="btn"
                      disabled={busy !== null || writer.accepted}
                      onClick={() => void resolve(writer.writerId, "submit_new_edit")}
                      data-testid="object-store-prior-submit"
                    >
                      {busy === `${writer.writerId}:submit_new_edit`
                        ? "正在提交…"
                        : "基于最新值提交新编辑"}
                    </button>
                  </div>
                  <p className="setting-help">不会自动重放旧成员、喜欢或统计。</p>
                </li>
              ))}
            </ul>
          )}
        </div>
      ) : null}
    </section>
  );
}
