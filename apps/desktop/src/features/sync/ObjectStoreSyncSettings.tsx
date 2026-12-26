import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";

import type {
  ObjectStoreAddressingDto,
  ObjectStoreCapabilitiesDto,
  ObjectStoreConfigureRequest,
  ObjectStoreSyncStatusDto,
} from "../../ipc/ipc-types.generated";
import { objectStoreSyncAdapter, type ObjectStoreSyncAdapter } from "./objectStoreSyncAdapter";
import {
  ObjectStoreMergePreviewPanel,
  ObjectStoreInitialScopePanel,
} from "./ObjectStoreSyncPreviewPanels";
import {
  ObjectStoreDeletionPanel,
  ObjectStoreIdentityPanel,
  ObjectStorePlaylistPanel,
  ObjectStorePriorWritersPanel,
} from "./ObjectStoreSyncResolutionPanels";
import { ObjectStoreInventoryPanel, ObjectStoreRepairPanel } from "./ObjectStoreSyncRepairPanels";
import {
  conflictKindText,
  failureKindText,
  messageText,
  objectStoreSyncErrorText,
  phaseText,
  syncStateText,
  waitReasonText,
} from "./objectStoreSyncText";

const CAPABILITY_LABELS: readonly (readonly [
  keyof Omit<ObjectStoreCapabilitiesDto, "unsupportedReason">,
  string,
])[] = [
  ["transport", "远端传输"],
  ["preview", "合并预览"],
  ["initialScope", "首发范围与原端恢复"],
  ["identity", "映射歧义"],
  ["playlistConflicts", "歌单重名"],
  ["deletionReviews", "删除范围变化"],
  ["priorWriters", "旧副本待办"],
  ["repair", "定向修复"],
  ["inventory", "空间盘点"],
  ["cleanup", "安全清理"],
];

function keyOrFallback(key: string | null, fallback: string): string {
  if (key === null) return fallback;
  return messageText(key) ?? fallback;
}

function statusNotice(action: string): string {
  switch (action) {
    case "enable":
      return "对象存储同步已启用。";
    case "disable":
      return "对象存储同步已停用，待处理内容仍保存在本机。";
    case "pause":
      return "对象存储同步已暂停，待处理内容仍保存在本机。";
    case "resume":
      return "对象存储同步已恢复。";
    case "cancel":
      return "已请求取消当前同步轮次。";
    case "now":
      return "已请求立即同步。";
    case "retry":
      return "已重新检查凭据并请求同步。";
    case "unbind":
      return "已解除对象存储同步绑定；本地音乐库、文件和待处理内容均保留。";
    default:
      return "操作已完成。";
  }
}

function unsupportedCapabilities(capabilities: ObjectStoreCapabilitiesDto): readonly string[] {
  return CAPABILITY_LABELS.filter(([key]) => !capabilities[key]).map(([, label]) => label);
}

export function ObjectStoreSyncSettings({
  libraryRoot,
  adapter = objectStoreSyncAdapter,
}: {
  readonly libraryRoot?: string;
  readonly adapter?: ObjectStoreSyncAdapter;
}) {
  const [status, setStatus] = useState<ObjectStoreSyncStatusDto | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [showConfig, setShowConfig] = useState(false);
  const [configError, setConfigError] = useState<string | null>(null);

  const [origin, setOrigin] = useState("");
  const [region, setRegion] = useState("");
  const [bucket, setBucket] = useState("");
  const [prefix, setPrefix] = useState("");
  const [addressing, setAddressing] = useState<ObjectStoreAddressingDto>("path");
  const [syncAccessKeyId, setSyncAccessKeyId] = useState("");
  const [syncSecretAccessKey, setSyncSecretAccessKey] = useState("");
  const [maintenanceAccessKeyId, setMaintenanceAccessKeyId] = useState("");
  const [maintenanceSecretAccessKey, setMaintenanceSecretAccessKey] = useState("");
  const [enableOnSave, setEnableOnSave] = useState(true);

  const requestRef = useRef(0);
  const statusLoadRef = useRef(0);
  const statusVersionRef = useRef(0);
  const mountedRef = useRef(true);

  const acceptStatus = useCallback((next: ObjectStoreSyncStatusDto) => {
    if (!mountedRef.current) return;
    statusVersionRef.current += 1;
    setStatus(next);
    setLoading(false);
    setError(null);
  }, []);

  const loadStatus = useCallback(
    async (showLoading: boolean) => {
      const loadId = ++statusLoadRef.current;
      const version = statusVersionRef.current;
      if (showLoading) setLoading(true);
      try {
        const next = await adapter.status();
        if (!mountedRef.current || loadId !== statusLoadRef.current) return;
        if (statusVersionRef.current === version) acceptStatus(next);
      } catch (cause) {
        if (!mountedRef.current || loadId !== statusLoadRef.current) return;
        setError(objectStoreSyncErrorText(cause));
        setLoading(false);
      }
    },
    [acceptStatus, adapter],
  );

  useEffect(() => {
    mountedRef.current = true;
    requestRef.current += 1;
    statusLoadRef.current += 1;
    statusVersionRef.current += 1;
    setStatus(null);
    setLoading(true);
    setError(null);
    setNotice(null);
    setShowConfig(false);
    setConfigError(null);
    const stop = adapter.subscribeStatus(
      (next) => {
        acceptStatus(next);
      },
      (cause) => {
        if (mountedRef.current) setError(objectStoreSyncErrorText(cause));
      },
    );
    void loadStatus(true);
    return () => {
      mountedRef.current = false;
      requestRef.current += 1;
      statusLoadRef.current += 1;
      stop();
    };
  }, [libraryRoot, adapter, acceptStatus, loadStatus]);

  const refreshStatus = useCallback(() => {
    const loadId = ++statusLoadRef.current;
    const version = statusVersionRef.current;
    void adapter
      .status()
      .then((next) => {
        if (!mountedRef.current || loadId !== statusLoadRef.current) return;
        if (statusVersionRef.current === version) acceptStatus(next);
      })
      .catch(() => undefined);
  }, [acceptStatus, adapter]);

  async function runStatusAction(action: string, run: () => Promise<ObjectStoreSyncStatusDto>) {
    if (busy !== null) return;
    const id = ++requestRef.current;
    const version = statusVersionRef.current;
    setBusy(action);
    setError(null);
    setNotice(null);
    try {
      const next = await run();
      if (!mountedRef.current || id !== requestRef.current) return;
      if (statusVersionRef.current === version) acceptStatus(next);
      setNotice(statusNotice(action));
    } catch (cause) {
      if (!mountedRef.current || id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
      refreshStatus();
    } finally {
      if (mountedRef.current && id === requestRef.current) setBusy(null);
    }
  }

  function openConfig() {
    if (status?.config) {
      setOrigin(status.config.origin);
      setRegion(status.config.region);
      setBucket(status.config.bucket);
      setPrefix(status.config.prefix);
      setAddressing(status.config.addressing);
    }
    setSyncAccessKeyId("");
    setSyncSecretAccessKey("");
    setMaintenanceAccessKeyId("");
    setMaintenanceSecretAccessKey("");
    setEnableOnSave(status?.enabled ?? true);
    setConfigError(null);
    setShowConfig(true);
  }

  function clearCredentialFields() {
    setSyncAccessKeyId("");
    setSyncSecretAccessKey("");
    setMaintenanceAccessKeyId("");
    setMaintenanceSecretAccessKey("");
  }

  async function submitConfig(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy !== null) return;
    const trimmedOrigin = origin.trim();
    const trimmedRegion = region.trim();
    const trimmedBucket = bucket.trim();
    const trimmedPrefix = prefix.trim();
    const syncAccess = syncAccessKeyId.trim();
    const syncSecret = syncSecretAccessKey;
    const maintAccess = maintenanceAccessKeyId.trim();
    const maintSecret = maintenanceSecretAccessKey;
    // Clear secret state immediately: even a failed validation must not echo
    // credentials back into inputs or accessible DOM text.
    clearCredentialFields();
    setConfigError(null);

    if (
      !trimmedOrigin.startsWith("https://") ||
      trimmedOrigin.length <= "https://".length ||
      /[\s@?#]/.test(trimmedOrigin)
    ) {
      setConfigError("Origin 必须使用不含凭据、查询或片段的 https:// 地址。");
      return;
    }
    if (trimmedRegion === "" || trimmedBucket === "" || trimmedPrefix === "") {
      setConfigError("Region、Bucket 和 Prefix 均不能为空。");
      return;
    }
    if (
      trimmedPrefix.startsWith("/") ||
      trimmedPrefix.endsWith("/") ||
      trimmedPrefix.split("/").some((part) => part === "." || part === "..")
    ) {
      setConfigError("Prefix 不能以 / 开头或结尾，也不能包含 . 或 .. 段。");
      return;
    }
    if (syncAccess === "" || syncSecret === "") {
      setConfigError("请输入同步访问密钥 ID 和密钥。");
      return;
    }
    if ((maintAccess === "") !== (maintSecret === "")) {
      setConfigError("维护凭据必须同时填写访问密钥 ID 和密钥，或同时留空。");
      return;
    }
    if (maintAccess !== "" && maintAccess === syncAccess) {
      setConfigError("维护凭据必须与同步凭据不同。");
      return;
    }
    const request: ObjectStoreConfigureRequest = {
      origin: trimmedOrigin,
      region: trimmedRegion,
      bucket: trimmedBucket,
      prefix: trimmedPrefix,
      addressing,
      syncAccessKeyId: syncAccess,
      syncSecretAccessKey: syncSecret,
      maintenanceAccessKeyId: maintAccess === "" ? null : maintAccess,
      maintenanceSecretAccessKey: maintSecret === "" ? null : maintSecret,
      enable: enableOnSave,
    };
    const id = ++requestRef.current;
    const version = statusVersionRef.current;
    setBusy("config");
    setError(null);
    setNotice(null);
    try {
      const next = await adapter.configure(request);
      if (!mountedRef.current || id !== requestRef.current) return;
      if (statusVersionRef.current === version) acceptStatus(next);
      setShowConfig(false);
      setNotice("对象存储同步配置已保存，凭据仅写入本机安全存储，不会回显。");
    } catch (cause) {
      if (!mountedRef.current || id !== requestRef.current) return;
      setConfigError(objectStoreSyncErrorText(cause));
      refreshStatus();
    } finally {
      if (mountedRef.current && id === requestRef.current) setBusy(null);
    }
  }

  function unbind() {
    if (busy !== null) return;
    const confirmed = window.confirm(
      "解除对象存储同步会停止自动同步并解除本机绑定；本地音乐库、音乐、歌单和待处理内容都会保留，不会删除任何文件。确定解除吗？",
    );
    if (!confirmed) return;
    void runStatusAction("unbind", adapter.unbind);
  }

  if (loading && status === null) {
    return (
      <section
        className="settings-section object-store-sync"
        aria-labelledby="object-store-sync-title"
        aria-busy="true"
      >
        <header className="settings-section-head">
          <h2 id="object-store-sync-title">对象存储同步</h2>
          <p>正在读取对象存储同步状态…</p>
        </header>
        <p className="setting-help" role="status" data-testid="object-store-loading">
          正在读取对象存储同步状态…
        </p>
      </section>
    );
  }

  if (status === null) {
    return (
      <section
        className="settings-section object-store-sync"
        aria-labelledby="object-store-sync-title"
      >
        <header className="settings-section-head">
          <h2 id="object-store-sync-title">对象存储同步</h2>
          <p>管理对象存储配置、同步进度、冲突和修复。</p>
        </header>
        <p className="settings-note" role="alert" data-testid="object-store-error">
          {error ?? "无法读取对象存储同步状态。"}
        </p>
        <button
          type="button"
          className="btn"
          onClick={() => void loadStatus(true)}
          data-testid="object-store-retry-load"
        >
          重试读取状态
        </button>
      </section>
    );
  }

  const unsupported = unsupportedCapabilities(status.capabilities);
  const offline =
    status.lastFailure?.kind === "network" || status.waiting.reason === "network_offline";
  const unavailable =
    status.lastFailure?.kind === "vault" ||
    status.lastFailure?.kind === "local" ||
    status.lastFailure?.kind === "protocol";
  const config = status.config;
  const showConfigForm = showConfig || !status.configured;
  const canUseSync = status.configured && status.enabled && !status.paused;
  const advancedKey = libraryRoot ?? "active";

  return (
    <section
      className="settings-section object-store-sync"
      aria-labelledby="object-store-sync-title"
    >
      <header className="settings-section-head">
        <h2 id="object-store-sync-title">对象存储同步</h2>
        <p>独立于局域网同步：管理对象存储配置、合并预览、等待上传、冲突和空间盘点。</p>
      </header>

      <div className="object-store-status-head" data-testid="object-store-status">
        <div>
          <strong data-testid="object-store-state">{syncStateText(status.syncState)}</strong>
          <span className="setting-help"> · {phaseText(status.phase)}</span>
        </div>
        {config ? (
          <span className="setting-help" data-testid="object-store-config-summary">
            {config.origin} · {config.bucket}/{config.prefix} · {config.region} ·{" "}
            {config.addressing === "path" ? "路径寻址" : "虚拟主机寻址"}
          </span>
        ) : (
          <span className="setting-help">尚未配置对象存储端点</span>
        )}
      </div>

      {error ? (
        <p className="settings-note" role="alert" data-testid="object-store-error">
          {error}
        </p>
      ) : null}
      {notice ? (
        <p className="settings-note" role="status" data-testid="object-store-notice">
          {notice}
        </p>
      ) : null}
      {unsupported.length > 0 || status.capabilities.unsupportedReason !== null ? (
        <p
          className="settings-note object-store-warning"
          role="status"
          data-testid="object-store-capabilities"
        >
          当前版本未绑定部分能力（unsupported）：
          {unsupported.length > 0 ? unsupported.join("、") : "高级操作"}。
          {status.capabilities.unsupportedReason
            ? ` ${keyOrFallback(status.capabilities.unsupportedReason, "需要装配对应的传输或维护会话。")}`
            : ""}
        </p>
      ) : null}
      {offline ? (
        <p
          className="settings-note object-store-warning"
          role="alert"
          data-testid="object-store-offline"
        >
          当前离线，已保存的内容会在恢复连接后继续同步。
        </p>
      ) : null}
      {unavailable ? (
        <p
          className="settings-note object-store-warning"
          role="alert"
          data-testid="object-store-unavailable"
        >
          本机或远端同步服务暂时不可用：{failureKindText(status.lastFailure?.kind ?? "local")}。
          已保存的本地内容仍保留。
        </p>
      ) : null}

      {status.syncState === "unconfigured" || !status.configured ? (
        <p className="settings-note" data-testid="object-store-empty">
          尚未配置对象存储同步。填写端点和凭据后，本地已保存的内容才会开始同步；凭据只保存在本机安全存储，不会回显。
        </p>
      ) : null}
      {status.configured && status.phase === "disabled" ? (
        <p className="settings-note" data-testid="object-store-disabled">
          对象存储同步已停用。已保存的本地内容会保留，启用后继续。
        </p>
      ) : null}
      {status.configured && status.paused ? (
        <p className="settings-note" data-testid="object-store-paused">
          已暂停。已保存的本地内容会保留，恢复后继续。
        </p>
      ) : null}
      {status.phase === "unbound" ? (
        <p className="settings-note" data-testid="object-store-unbound">
          已解除同步绑定。本地音乐库、文件和待处理内容仍保留。
        </p>
      ) : null}

      {status.waiting.waitingUploads > 0 || status.waiting.reason !== null ? (
        <div
          className="settings-note object-store-waiting"
          role="status"
          data-testid="object-store-waiting"
        >
          <strong>等待上传：{status.waiting.waitingUploads} 项</strong>
          <span>
            {waitReasonText(status.waiting.reason)} ·{" "}
            {keyOrFallback(status.waiting.messageKey, "等待上传或冲突处理。")}
          </span>
          <span className="setting-help">
            {status.waiting.eligible ? "当前可以开始或重试上传。" : "当前不满足自动上传条件。"}
            {status.waiting.timeoutTakeoverAvailable ? " 可接管超时上传。" : ""}
          </span>
          <div className="setting-choices">
            {status.waiting.timeoutTakeoverAvailable ? (
              <button
                type="button"
                className="btn"
                disabled={busy !== null}
                onClick={() => void runStatusAction("now", adapter.syncNow)}
                data-testid="object-store-waiting-takeover"
              >
                {busy === "now" ? "正在接管…" : "接管超时上传"}
              </button>
            ) : null}
            {status.waiting.canRetry ? (
              <button
                type="button"
                className="btn"
                disabled={busy !== null}
                onClick={() => void runStatusAction("retry", adapter.retry)}
                data-testid="object-store-waiting-retry"
              >
                {busy === "retry" ? "正在重试…" : "重试同步"}
              </button>
            ) : null}
          </div>
        </div>
      ) : null}

      {status.conflict.active ||
      status.credentialRequired ||
      status.phase === "authorization_required" ? (
        <div
          className="settings-note object-store-conflict"
          role="alert"
          data-testid="object-store-conflict"
        >
          <strong>需要处理：{conflictKindText(status.conflict.kind)}</strong>
          <span>{keyOrFallback(status.conflict.messageKey, "存在需要处理的冲突或授权问题。")}</span>
          <div className="setting-choices">
            {status.conflict.canRetry || status.credentialRequired ? (
              <button
                type="button"
                className="btn"
                disabled={busy !== null}
                onClick={() => void runStatusAction("retry", adapter.retry)}
                data-testid="object-store-conflict-retry"
              >
                {busy === "retry" ? "正在重试…" : "重试同步"}
              </button>
            ) : null}
            <button
              type="button"
              className="btn"
              disabled={busy !== null || !canUseSync}
              onClick={() => void runStatusAction("now", adapter.syncNow)}
              data-testid="object-store-conflict-now"
            >
              {busy === "now" ? "正在同步…" : "立即同步"}
            </button>
            <button
              type="button"
              className="btn"
              onClick={openConfig}
              data-testid="object-store-conflict-credentials"
            >
              重新配置凭据
            </button>
          </div>
        </div>
      ) : null}

      <div
        className="object-store-buckets object-store-status-buckets"
        aria-label="同步状态分类"
        data-testid="object-store-buckets"
      >
        <div data-testid="object-store-saved">
          <span>已保存</span>
          <strong>
            {status.saved.plays} 次播放 · {status.saved.operations} 项更改
          </strong>
          <span className="setting-help">
            本地已保存 · 等待同步。传输完成并核对关系后显示已完整同步。
          </span>
        </div>
        <div data-testid="object-store-transferring">
          <span>传输中</span>
          <strong>
            {status.transferring.active
              ? `第 ${status.transferring.roundId ?? "?"} 轮传输中`
              : "当前没有传输中的批次"}
          </strong>
          <span className="setting-help">
            待处理操作 {status.transferring.pendingOperations} · 候选{" "}
            {status.transferring.pendingCandidates} · 入站 {status.transferring.pendingIncoming}
          </span>
        </div>
        <div data-testid="object-store-pending">
          <span>待处理</span>
          <strong>
            {status.pending.operations + status.pending.candidates + status.pending.incoming} 项
          </strong>
          <span className="setting-help">
            操作 {status.pending.operations} · 候选 {status.pending.candidates} · 入站{" "}
            {status.pending.incoming} · 等待上传 {status.pending.waitingUploads}
            {status.pending.frozenBatch ? " · 已冻结批次" : ""}
            {status.pending.confirmedBatch === null
              ? ""
              : ` · 最近确认批次 ${status.pending.confirmedBatch}`}
            {status.pending.conflicts > 0 ? " · 存在冲突" : ""}
          </span>
        </div>
        <div data-testid="object-store-complete">
          <span>已完整同步</span>
          <strong>
            {status.complete.offlineComplete
              ? "已完整同步（可离线播放）"
              : status.complete.version === null
                ? "尚未完整同步"
                : `版本 ${status.complete.version}`}
          </strong>
          <span className="setting-help">
            {status.complete.observedVersion === null
              ? "尚未观察到远端版本"
              : `已观察版本 ${status.complete.observedVersion}`}
            {status.complete.offlineComplete ? " · 断开存储也可离线播放" : ""}
          </span>
        </div>
      </div>

      {status.lastFailure ? (
        <p className="setting-help" data-testid="object-store-last-failure">
          最近失败：{failureKindText(status.lastFailure.kind)} ·{" "}
          {keyOrFallback(status.lastFailure.messageKey, "同步任务未完成。")}
        </p>
      ) : null}

      <div className="setting-choices object-store-lifecycle" aria-label="对象存储同步操作">
        {!status.configured ? (
          <button
            type="button"
            className="btn btn-primary"
            onClick={openConfig}
            data-testid="object-store-open-config"
          >
            配置对象存储同步
          </button>
        ) : (
          <>
            {!status.enabled ? (
              <button
                type="button"
                className="btn btn-primary"
                disabled={busy !== null}
                onClick={() => void runStatusAction("enable", adapter.enable)}
                data-testid="object-store-enable"
              >
                {busy === "enable" ? "正在启用…" : "启用同步"}
              </button>
            ) : null}
            {status.enabled && !status.paused ? (
              <button
                type="button"
                className="btn"
                disabled={busy !== null}
                onClick={() => void runStatusAction("pause", adapter.pause)}
                data-testid="object-store-pause"
              >
                {busy === "pause" ? "正在暂停…" : "暂停"}
              </button>
            ) : null}
            {status.paused ? (
              <button
                type="button"
                className="btn btn-primary"
                disabled={busy !== null}
                onClick={() => void runStatusAction("resume", adapter.resume)}
                data-testid="object-store-resume"
              >
                {busy === "resume" ? "正在恢复…" : "恢复同步"}
              </button>
            ) : null}
            <button
              type="button"
              className="btn"
              disabled={busy !== null || !canUseSync}
              onClick={() => void runStatusAction("now", adapter.syncNow)}
              data-testid="object-store-sync-now"
            >
              {busy === "now" ? "正在同步…" : "立即同步"}
            </button>
            <button
              type="button"
              className="btn"
              disabled={busy !== null || status.activeRound === null}
              onClick={() => void runStatusAction("cancel", adapter.cancel)}
              data-testid="object-store-cancel"
            >
              {busy === "cancel" ? "正在取消…" : "取消当前轮次"}
            </button>
            <button
              type="button"
              className="btn"
              disabled={busy !== null || !status.enabled}
              onClick={() => void runStatusAction("retry", adapter.retry)}
              data-testid="object-store-retry"
            >
              {busy === "retry" ? "正在重试…" : "重试 / 更新凭据后重试"}
            </button>
            {status.enabled ? (
              <button
                type="button"
                className="btn"
                disabled={busy !== null}
                onClick={() => void runStatusAction("disable", adapter.disable)}
                data-testid="object-store-disable"
              >
                {busy === "disable" ? "正在停用…" : "停用"}
              </button>
            ) : null}
            <button
              type="button"
              className="btn"
              onClick={openConfig}
              data-testid="object-store-edit-config"
            >
              修改配置
            </button>
            <button
              type="button"
              className="btn"
              disabled={busy !== null}
              onClick={unbind}
              data-testid="object-store-unbind"
            >
              {busy === "unbind" ? "正在解除…" : "解除绑定"}
            </button>
          </>
        )}
      </div>

      {config ? (
        <p className="setting-help" data-testid="object-store-credentials">
          同步凭据：{config.hasSyncCredential ? "已保存在本机安全存储" : "缺失"} · 维护凭据：
          {config.hasMaintenanceCredential ? "已保存在本机安全存储" : "未配置"}
        </p>
      ) : null}

      {showConfigForm ? (
        <form
          className="object-store-config"
          onSubmit={(event) => void submitConfig(event)}
          data-testid="object-store-config-form"
        >
          <h3>{status.configured ? "修改对象存储配置" : "配置对象存储同步"}</h3>
          <p className="setting-help">
            凭据只写入本机安全存储；页面不会回填或回显密钥。端点必须使用 HTTPS。
          </p>
          <div className="object-store-form-grid">
            <label className="storage-value" htmlFor="object-store-origin">
              <strong>Origin</strong>
              <input
                id="object-store-origin"
                type="url"
                value={origin}
                onChange={(event) => setOrigin(event.target.value)}
                placeholder="https://s3.example.com"
                autoComplete="off"
                disabled={busy !== null}
              />
            </label>
            <label className="storage-value" htmlFor="object-store-region">
              <strong>Region</strong>
              <input
                id="object-store-region"
                type="text"
                value={region}
                onChange={(event) => setRegion(event.target.value)}
                placeholder="us-east-1"
                autoComplete="off"
                disabled={busy !== null}
              />
            </label>
            <label className="storage-value" htmlFor="object-store-bucket">
              <strong>Bucket</strong>
              <input
                id="object-store-bucket"
                type="text"
                value={bucket}
                onChange={(event) => setBucket(event.target.value)}
                autoComplete="off"
                disabled={busy !== null}
              />
            </label>
            <label className="storage-value" htmlFor="object-store-prefix">
              <strong>Prefix</strong>
              <input
                id="object-store-prefix"
                type="text"
                value={prefix}
                onChange={(event) => setPrefix(event.target.value)}
                placeholder="echo/library"
                autoComplete="off"
                disabled={busy !== null}
              />
            </label>
            <label className="storage-value" htmlFor="object-store-addressing">
              <strong>寻址方式</strong>
              <select
                id="object-store-addressing"
                value={addressing}
                onChange={(event) => setAddressing(event.target.value as ObjectStoreAddressingDto)}
                disabled={busy !== null}
              >
                <option value="path">路径寻址</option>
                <option value="virtual_hosted">虚拟主机寻址</option>
              </select>
            </label>
            <label className="storage-value" htmlFor="object-store-sync-access">
              <strong>同步访问密钥 ID</strong>
              <input
                id="object-store-sync-access"
                type="text"
                value={syncAccessKeyId}
                onChange={(event) => setSyncAccessKeyId(event.target.value)}
                autoComplete="off"
                disabled={busy !== null}
              />
            </label>
            <label className="storage-value" htmlFor="object-store-sync-secret">
              <strong>同步密钥</strong>
              <input
                id="object-store-sync-secret"
                type="password"
                value={syncSecretAccessKey}
                onChange={(event) => setSyncSecretAccessKey(event.target.value)}
                autoComplete="new-password"
                disabled={busy !== null}
              />
            </label>
            <label className="storage-value" htmlFor="object-store-maint-access">
              <strong>维护访问密钥 ID（可选）</strong>
              <input
                id="object-store-maint-access"
                type="text"
                value={maintenanceAccessKeyId}
                onChange={(event) => setMaintenanceAccessKeyId(event.target.value)}
                autoComplete="off"
                disabled={busy !== null}
              />
            </label>
            <label className="storage-value" htmlFor="object-store-maint-secret">
              <strong>维护密钥（可选）</strong>
              <input
                id="object-store-maint-secret"
                type="password"
                value={maintenanceSecretAccessKey}
                onChange={(event) => setMaintenanceSecretAccessKey(event.target.value)}
                autoComplete="new-password"
                disabled={busy !== null}
              />
            </label>
          </div>
          <p className="setting-help">
            维护凭据用于空间清理，必须与同步凭据不同；定向修复不需要删除权限。两项维护凭据必须同时填写或同时留空。
          </p>
          <label className="setting-choice">
            <input
              type="checkbox"
              checked={enableOnSave}
              onChange={(event) => setEnableOnSave(event.target.checked)}
              disabled={busy !== null}
            />
            保存后启用同步
          </label>
          {configError ? (
            <p className="settings-note" role="alert" data-testid="object-store-config-error">
              {configError}
            </p>
          ) : null}
          <div className="setting-choices">
            <button
              type="submit"
              className="btn btn-primary"
              disabled={busy !== null}
              data-testid="object-store-config-submit"
            >
              {busy === "config" ? "正在保存…" : "保存配置"}
            </button>
            {status.configured ? (
              <button
                type="button"
                className="btn"
                disabled={busy !== null}
                onClick={() => {
                  clearCredentialFields();
                  setConfigError(null);
                  setShowConfig(false);
                }}
                data-testid="object-store-config-cancel"
              >
                取消
              </button>
            ) : null}
          </div>
        </form>
      ) : null}

      {status.configured ? (
        <div className="object-store-advanced" key={advancedKey}>
          <ObjectStoreMergePreviewPanel adapter={adapter} onRefreshStatus={refreshStatus} />
          <ObjectStoreInitialScopePanel adapter={adapter} onRefreshStatus={refreshStatus} />
          <ObjectStoreIdentityPanel adapter={adapter} />
          <ObjectStorePlaylistPanel adapter={adapter} />
          <ObjectStoreDeletionPanel adapter={adapter} onRefreshStatus={refreshStatus} />
          <ObjectStorePriorWritersPanel adapter={adapter} onRefreshStatus={refreshStatus} />
          <ObjectStoreRepairPanel adapter={adapter} onRefreshStatus={refreshStatus} />
          <ObjectStoreInventoryPanel adapter={adapter} onRefreshStatus={refreshStatus} />
        </div>
      ) : null}
    </section>
  );
}
