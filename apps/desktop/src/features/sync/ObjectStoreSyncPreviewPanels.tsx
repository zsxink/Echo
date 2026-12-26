import { useEffect, useRef, useState } from "react";

import type {
  ObjectStoreInitialScopeDto,
  ObjectStoreMergeConfirmDto,
  ObjectStoreMergePreviewDto,
  ObjectStoreProvenanceDto,
  ObjectStoreStaleReasonDto,
} from "../../ipc/ipc-types.generated";
import type { ObjectStoreSyncAdapter } from "./objectStoreSyncAdapter";
import {
  actionOutcomeText,
  formatBytes,
  mappingStatusText,
  messageText,
  objectStoreSyncErrorText,
  recoveryModeText,
} from "./objectStoreSyncText";

function staleReasonText(reason: ObjectStoreStaleReasonDto | null): string {
  switch (reason) {
    case "local":
      return "本地内容已变化";
    case "remote":
      return "远端内容已变化";
    case "evidence":
      return "原件证据已变化";
    case "capacity":
      return "可用空间已变化";
    case "plan":
      return "合并计划已变化";
    case null:
      return "预览内容已变化";
  }
}

function keyOrFallback(key: string | null, fallback: string): string {
  if (key === null) return fallback;
  return messageText(key) ?? fallback;
}

export function ObjectStoreMergePreviewPanel({
  adapter,
  onRefreshStatus,
}: {
  readonly adapter: ObjectStoreSyncAdapter;
  readonly onRefreshStatus: () => void;
}) {
  const [provenance, setProvenance] = useState<ObjectStoreProvenanceDto>("local_library");
  const [availableBytes, setAvailableBytes] = useState("");
  const [preview, setPreview] = useState<ObjectStoreMergePreviewDto | null>(null);
  const [stale, setStale] = useState(false);
  const [confirmResult, setConfirmResult] = useState<ObjectStoreMergeConfirmDto | null>(null);
  const [busy, setBusy] = useState<"preview" | "confirm" | "cancel" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const requestRef = useRef(0);

  useEffect(
    () => () => {
      requestRef.current += 1;
    },
    [],
  );

  async function loadPreview() {
    const trimmed = availableBytes.trim();
    let parsed: number | null = null;
    if (trimmed !== "") {
      if (!/^\d+$/.test(trimmed) || !Number.isSafeInteger(Number(trimmed))) {
        setError("可用空间必须是非负整数（字节）。");
        return;
      }
      parsed = Number(trimmed);
    }
    const id = ++requestRef.current;
    setBusy("preview");
    setError(null);
    setNotice(null);
    setConfirmResult(null);
    try {
      const next = await adapter.preview({ provenance, availableBytes: parsed });
      if (id !== requestRef.current) return;
      setPreview(next);
      setStale(next.stale || next.staleReason !== null);
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  async function confirmPreview() {
    if (!preview || stale || preview.stale || preview.awaitingInitialCompletion) return;
    const id = ++requestRef.current;
    setBusy("confirm");
    setError(null);
    setNotice(null);
    try {
      const result = await adapter.previewConfirm(preview.previewId);
      if (id !== requestRef.current) return;
      if (result.outcome.kind === "stale" || result.outcome.kind === "conflict") {
        setStale(true);
        setNotice(actionOutcomeText(result.outcome));
      } else {
        setConfirmResult(result);
        setPreview(null);
        setStale(false);
        setNotice(actionOutcomeText(result.outcome));
      }
      onRefreshStatus();
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  async function cancelPreview() {
    if (!preview) return;
    const id = ++requestRef.current;
    setBusy("cancel");
    setError(null);
    setNotice(null);
    try {
      const outcome = await adapter.previewCancel(preview.previewId);
      if (id !== requestRef.current) return;
      setPreview(null);
      setStale(false);
      setNotice(actionOutcomeText(outcome));
      onRefreshStatus();
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  const blockingConflict = preview?.conflicts.some((conflict) => conflict.blocking) ?? false;
  const confirmBlocked =
    preview === null ||
    stale ||
    preview.stale ||
    preview.awaitingInitialCompletion ||
    blockingConflict ||
    !preview.space.fits ||
    preview.pendingReview > 0;

  return (
    <section
      className="settings-section object-store-panel"
      aria-labelledby="object-store-preview-title"
    >
      <header className="settings-section-head">
        <h3 id="object-store-preview-title">合并预览</h3>
        <p>确认前只计算复用、上传、下载和空间缺口，不修改歌曲、不传输媒体、不发布目录。</p>
      </header>
      <div className="setting-row object-store-form-row">
        <label className="storage-value" htmlFor="object-store-provenance">
          <strong>本机来源</strong>
          <select
            id="object-store-provenance"
            value={provenance}
            onChange={(event) => setProvenance(event.target.value as ObjectStoreProvenanceDto)}
            disabled={busy !== null}
          >
            <option value="local_library">本地音乐库</option>
            <option value="unverified_backup">未验证备份</option>
          </select>
        </label>
        <label className="storage-value" htmlFor="object-store-available-bytes">
          <strong>可用空间（字节，可选）</strong>
          <input
            id="object-store-available-bytes"
            type="text"
            inputMode="numeric"
            value={availableBytes}
            onChange={(event) => setAvailableBytes(event.target.value)}
            disabled={busy !== null}
            placeholder="留空则由原生侧读取"
          />
        </label>
        <button
          type="button"
          className="btn btn-primary"
          onClick={() => void loadPreview()}
          disabled={busy !== null}
          data-testid="object-store-preview-load"
        >
          {busy === "preview" ? "正在计算…" : preview ? "重新计算预览" : "生成合并预览"}
        </button>
      </div>
      {error ? (
        <p className="settings-note" role="alert" data-testid="object-store-preview-error">
          {error}
        </p>
      ) : null}
      {notice ? (
        <p className="settings-note" role="status" data-testid="object-store-preview-notice">
          {notice}
        </p>
      ) : null}
      {stale && preview ? (
        <div
          className="settings-note object-store-warning"
          role="alert"
          data-testid="object-store-preview-stale"
        >
          <strong>预览已失效：{staleReasonText(preview.staleReason)}。</strong>
          <span>请重新计算预览后再确认。</span>
        </div>
      ) : null}
      {preview ? (
        <div className="object-store-preview" data-testid="object-store-preview">
          <div className="object-store-buckets">
            <div>
              <span>复用</span>
              <strong>
                {preview.reuse.items} 项 · {formatBytes(preview.reuse.bytes)}
              </strong>
            </div>
            <div>
              <span>上传</span>
              <strong>
                {preview.upload.items} 项 · {formatBytes(preview.upload.bytes)}
              </strong>
            </div>
            <div>
              <span>下载</span>
              <strong>
                {preview.download.items} 项 · {formatBytes(preview.download.bytes)}
              </strong>
            </div>
            <div>
              <span>待核对</span>
              <strong>{preview.pendingReview} 项</strong>
            </div>
          </div>
          <p className="setting-help">
            远端版本 {preview.remoteVersion} · 代次 {preview.remoteGeneration} · 首发
            {preview.initialComplete
              ? "已完成"
              : preview.awaitingInitialCompletion
                ? "尚未完成（等待原端）"
                : "未完成"}
            {preview.hasExistingLocalSongs ? " · 本机已有歌曲" : " · 本机为空库"}
          </p>
          <div className="object-store-space" data-testid="object-store-preview-space">
            <span>
              可用{" "}
              {preview.space.availableBytes === null
                ? "未知"
                : formatBytes(preview.space.availableBytes)}
            </span>
            <span>需要 {formatBytes(preview.space.requiredBytes)}</span>
            <span>缺口 {formatBytes(preview.space.gapBytes)}</span>
            <strong>{preview.space.fits ? "空间足够" : "空间不足，不能确认"}</strong>
          </div>
          {preview.pendingReview > 0 ? (
            <p className="settings-note" role="alert">
              仍有 {preview.pendingReview} 项待核对，请先处理映射歧义或冲突后再确认。
            </p>
          ) : null}
          {preview.awaitingInitialCompletion ? (
            <p
              className="settings-note object-store-warning"
              role="alert"
              data-testid="object-store-preview-initial-incomplete"
            >
              远端首次发布尚未完成，其他设备不能接管首发；请等待原设备完成后再确认合并。
            </p>
          ) : null}
          {preview.conflicts.length > 0 ? (
            <div className="object-store-subsection">
              <h4>冲突与待核对</h4>
              <ul className="object-store-list">
                {preview.conflicts.map((conflict, index) => (
                  <li key={`${conflict.kind}-${index}`} data-testid="object-store-preview-conflict">
                    <strong>
                      {conflict.blocking ? "阻塞" : "提示"} · {conflict.kind}
                    </strong>
                    <span>{keyOrFallback(conflict.messageKey, "需要核对此冲突。")}</span>
                    {conflict.digest ? (
                      <span className="object-store-mono" data-selectable-text>
                        {conflict.digest}
                      </span>
                    ) : null}
                    {conflict.path ? <span data-selectable-text>{conflict.path}</span> : null}
                    {conflict.detail ? <span>{conflict.detail}</span> : null}
                    {conflict.localIds.length > 0 || conflict.sharedIds.length > 0 ? (
                      <span className="setting-help">
                        本机：{conflict.localIds.join("、") || "无"} · 远端：
                        {conflict.sharedIds.join("、") || "无"}
                      </span>
                    ) : null}
                  </li>
                ))}
              </ul>
            </div>
          ) : null}
          {preview.mappingCandidates.length > 0 ? (
            <div className="object-store-subsection">
              <h4>映射候选</h4>
              <ul className="object-store-list">
                {preview.mappingCandidates.map((candidate) => (
                  <li key={candidate.localSongId}>
                    <strong>
                      {candidate.title ?? "未命名歌曲"} · {mappingStatusText(candidate.status)}
                    </strong>
                    <span className="setting-help">本机歌曲 {candidate.localSongId}</span>
                    {candidate.digest ? (
                      <span className="setting-help">
                        摘要 <span className="object-store-mono">{candidate.digest}</span>
                      </span>
                    ) : null}
                    {candidate.candidates.length > 0 ? (
                      <span className="setting-help">
                        候选：
                        {candidate.candidates
                          .map(
                            (option) =>
                              `${option.sharedSongId}${option.title ? `（${option.title}）` : ""}`,
                          )
                          .join("、")}
                      </span>
                    ) : (
                      <span className="setting-help">暂无唯一候选，请保留待核对。</span>
                    )}
                  </li>
                ))}
              </ul>
            </div>
          ) : null}
          {preview.pathCollisions.length > 0 ? (
            <div className="object-store-subsection">
              <h4>路径冲突</h4>
              <ul className="object-store-list">
                {preview.pathCollisions.map((collision) => (
                  <li key={`${collision.path}-${collision.remoteSongId}`}>
                    <strong>{collision.resolution === "blocked" ? "已阻塞" : "本机改名"}</strong>
                    <span data-selectable-text>{collision.path}</span>
                    <span className="setting-help">
                      远端 {collision.remoteSongId}
                      {collision.localSongId ? ` · 本机 ${collision.localSongId}` : ""}
                      {collision.suggestedPath ? ` · 建议路径 ${collision.suggestedPath}` : ""}
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          ) : null}
          <div className="setting-choices">
            <button
              type="button"
              className="btn btn-primary"
              disabled={confirmBlocked || busy !== null}
              onClick={() => void confirmPreview()}
              data-testid="object-store-preview-confirm"
            >
              {busy === "confirm" ? "正在确认…" : "确认合并"}
            </button>
            <button
              type="button"
              className="btn"
              disabled={busy !== null}
              onClick={() => void cancelPreview()}
              data-testid="object-store-preview-cancel"
            >
              {busy === "cancel" ? "正在取消…" : "取消预览"}
            </button>
          </div>
        </div>
      ) : null}
      {confirmResult ? (
        <div className="settings-note" role="status" data-testid="object-store-preview-result">
          <strong>{actionOutcomeText(confirmResult.outcome)}</strong>
          <span>
            复用 {confirmResult.reused.items} 项、上传 {confirmResult.uploaded.items} 项、下载{" "}
            {confirmResult.downloaded.items} 项、关联 {confirmResult.links} 项、映射{" "}
            {confirmResult.mapped} 项
          </span>
          <span className="setting-help">
            {confirmResult.complete ? "已完整同步。" : "仍有待处理项，请查看状态。"}
            {confirmResult.missingCount > 0 ? ` 缺失 ${confirmResult.missingCount} 项。` : ""}
            {confirmResult.pendingCount > 0 ? ` 待处理 ${confirmResult.pendingCount} 项。` : ""}
            {confirmResult.version === null ? "" : ` 版本 ${confirmResult.version}。`}
          </span>
        </div>
      ) : null}
    </section>
  );
}

export function ObjectStoreInitialScopePanel({
  adapter,
  onRefreshStatus,
}: {
  readonly adapter: ObjectStoreSyncAdapter;
  readonly onRefreshStatus: () => void;
}) {
  const [scope, setScope] = useState<ObjectStoreInitialScopeDto | null>(null);
  const [stale, setStale] = useState(false);
  const [busy, setBusy] = useState<"load" | "confirm" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const requestRef = useRef(0);

  useEffect(
    () => () => {
      requestRef.current += 1;
    },
    [],
  );

  async function loadScope() {
    const id = ++requestRef.current;
    setBusy("load");
    setError(null);
    setNotice(null);
    try {
      const next = await adapter.initialScope();
      if (id !== requestRef.current) return;
      setScope(next);
      setStale(next.stale || next.staleReason !== null);
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  async function confirmScope() {
    if (
      !scope ||
      scope.previewId === null ||
      scope.originalRecovery.mode !== "original_owner" ||
      !scope.originalRecovery.canTakeOver ||
      stale
    ) {
      return;
    }
    const id = ++requestRef.current;
    setBusy("confirm");
    setError(null);
    setNotice(null);
    try {
      const result = await adapter.initialScopeConfirm(scope.previewId, scope.scopeVersion);
      if (id !== requestRef.current) return;
      if (result.outcome.kind === "stale" || result.outcome.kind === "conflict") {
        setStale(true);
        setNotice(actionOutcomeText(result.outcome));
      } else {
        setScope({
          ...scope,
          status: result.status,
          scopeVersion: result.scopeVersion,
          previewId: null,
          stale: false,
          staleReason: null,
        });
        setStale(false);
        setNotice(actionOutcomeText(result.outcome));
      }
      onRefreshStatus();
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  const recovery = scope?.originalRecovery ?? null;
  const canConfirmScope =
    scope !== null &&
    scope.previewId !== null &&
    recovery !== null &&
    recovery.mode === "original_owner" &&
    recovery.canTakeOver;
  return (
    <section
      className="settings-section object-store-panel"
      aria-labelledby="object-store-initial-title"
    >
      <header className="settings-section-head">
        <h3 id="object-store-initial-title">首发范围与原端恢复</h3>
        <p>核对首发范围变化、受影响依赖和原设备恢复；其他设备不能接管未完成的首次建库。</p>
      </header>
      <div className="setting-choices">
        <button
          type="button"
          className="btn btn-primary"
          onClick={() => void loadScope()}
          disabled={busy !== null}
          data-testid="object-store-initial-load"
        >
          {busy === "load" ? "正在检查…" : scope ? "重新检查首发范围" : "检查首发范围"}
        </button>
        {scope && canConfirmScope ? (
          <button
            type="button"
            className="btn"
            onClick={() => void confirmScope()}
            disabled={busy !== null || stale}
            data-testid="object-store-initial-confirm"
          >
            {busy === "confirm" ? "正在确认…" : `确认范围版本 ${scope.scopeVersion}`}
          </button>
        ) : null}
      </div>
      {scope && scope.previewId !== null && !canConfirmScope ? (
        <p className="setting-help" data-testid="object-store-initial-not-owner">
          仅原设备可确认首发范围变化；其他设备不会接管未完成的首次建库。
        </p>
      ) : null}
      {error ? (
        <p className="settings-note" role="alert" data-testid="object-store-initial-error">
          {error}
        </p>
      ) : null}
      {notice ? (
        <p className="settings-note" role="status" data-testid="object-store-initial-notice">
          {notice}
        </p>
      ) : null}
      {scope && stale ? (
        <p
          className="settings-note object-store-warning"
          role="alert"
          data-testid="object-store-initial-stale"
        >
          {scope.staleReason === null
            ? "首发范围已变化，请重新检查后再确认范围版本。"
            : `首发范围已变化：${staleReasonText(scope.staleReason)}。请重新检查后再确认范围版本。`}
        </p>
      ) : null}
      {scope ? (
        <div className="object-store-preview" data-testid="object-store-initial-scope">
          <p className="setting-help">
            范围版本 {scope.scopeVersion} · 已覆盖至 {scope.status.coveredThrough} · 已发布{" "}
            {scope.status.publishedSongs} 首 · 待发布 {scope.status.pendingSongs} 首 · 暂停{" "}
            {scope.status.pausedSongs} 首 · 新歌延后 {scope.deferredNew} 首 · 依赖{" "}
            {scope.status.pendingDependents} 项 · 已确认批次 {scope.status.confirmedBatches}
          </p>
          <p className="setting-help">
            远端版本 {scope.status.remoteVersion} · 模式 {scope.status.mode} ·{" "}
            {scope.status.complete ? "首发已完成" : "首发尚未完成"}
            {scope.unreadable.length > 0 ? ` · 不可读 ${scope.unreadable.length} 项` : ""}
          </p>
          {scope.messageKey ? (
            <p className="setting-help">{keyOrFallback(scope.messageKey, "请核对首发范围。")}</p>
          ) : null}
          {recovery ? (
            <div
              className="settings-note object-store-recovery"
              data-testid="object-store-original-recovery"
            >
              <strong>原端恢复：{recoveryModeText(recovery.mode)}</strong>
              <span>
                {keyOrFallback(
                  recovery.titleKey,
                  recovery.canTakeOver
                    ? "原设备可以继续完成首发"
                    : "其他设备不能接管未完成的首次建库",
                )}
              </span>
              <span>
                {keyOrFallback(
                  recovery.explanationKey,
                  recovery.mode === "other_device"
                    ? "其他设备不能接管未完成的首次建库任务；请等待原设备恢复，或在新的空前缀另建音乐库。"
                    : recovery.mode === "original_owner"
                      ? "本机持有匹配的发布者身份，可继续完成已发布批次。"
                      : "首发未完成时仅可读取已发布范围，本地编辑会先保存在本机。",
                )}
              </span>
              {recovery.recoveryHintKey ? (
                <span className="setting-help">
                  {keyOrFallback(
                    recovery.recoveryHintKey,
                    "请恢复原设备后继续；不要在其他设备上另起接管。",
                  )}
                </span>
              ) : null}
              <span className="setting-help">
                {recovery.originalDeviceAvailable
                  ? "原设备当前可用。"
                  : "原设备当前不可用；已有成果会保留，可在新的空前缀另建音乐库。"}
              </span>
            </div>
          ) : null}
          {scope.changes.length > 0 ? (
            <div className="object-store-subsection">
              <h4>范围变化</h4>
              <ul className="object-store-list">
                {scope.changes.map((change) => (
                  <li
                    key={`${change.kind}-${change.localSongId}`}
                    data-testid="object-store-scope-change"
                  >
                    <strong>{change.kind === "replaced" ? "原件被替换" : "歌曲被删除"}</strong>
                    <span>本机歌曲 {change.localSongId}</span>
                    <span className="setting-help">
                      旧摘要 {change.oldDigest}
                      {change.newDigest ? ` → 新摘要 ${change.newDigest}` : ""} ·{" "}
                      {change.published ? "已发布" : "尚未发布"}
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          ) : null}
          {scope.dependents.length > 0 ? (
            <div className="object-store-subsection">
              <h4>受影响依赖</h4>
              <ul className="object-store-list">
                {scope.dependents.map((dependency) => (
                  <li key={dependency.key}>
                    <strong>{dependency.label}</strong>
                    <span className="setting-help">
                      {dependency.songId ? `关联歌曲 ${dependency.songId}` : dependency.key}
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          ) : null}
          {scope.unreadable.length > 0 ? (
            <div className="object-store-subsection">
              <h4>不可读项目</h4>
              <ul className="object-store-list">
                {scope.unreadable.map((item) => (
                  <li key={item} data-selectable-text>
                    {item}
                  </li>
                ))}
              </ul>
            </div>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}
