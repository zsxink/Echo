import { useCallback, useEffect, useRef, useState } from "react";

import type {
  DiscoveredHost,
  SyncPairingCode,
  SyncPeer,
  SyncStatus,
} from "../../ipc/ipc-types.generated";
import { lanSyncAdapter, type LanSyncRole } from "./lanSyncAdapter";
import { SyncConflictsPanel } from "./SyncConflictsPanel";
import { compareSyncStatus } from "./syncStatusOrder";

/**
 * A closed session is not the same as a never-configured one: the persisted
 * intent separates a deliberate stop (pairing kept) from a pause (resumable)
 * and from a library that has no pairing at all.
 */
function describeStatus(status: SyncStatus | null, loading: boolean): string {
  if (loading) return "正在读取同步服务状态…";
  if (!status) return "无法读取同步服务状态";
  if (status.restoreExhausted) {
    return "自动恢复已停止尝试；可手动重试恢复";
  }
  if (status.lastError) return `同步服务错误：${syncErrorText(status.lastError)}`;
  switch (status.state) {
    case "disabled":
      // "Stopped" only means a deliberate stop when this library actually has
      // a pairing; an unconfigured library is simply closed.
      return status.sessionIntent === "stopped" && status.libraryId
        ? "已停止（配对关系保留）"
        : "已关闭";
    case "restoring":
      // The startup path never waits for the restoration, so the pending
      // attempt has to be visible instead of looking like a closed session.
      return "正在恢复上次的同步会话…";
    case "hosting":
      return "正在作为主机运行";
    case "connected":
      return "已连接";
    case "syncing":
      return "正在同步";
    case "paused":
      return "已暂停（配对关系保留，可继续）";
    case "failed":
      return status.sessionIntent === "stopped" ? "同步服务已停止" : "同步服务失败";
  }
}

export function LanSyncSettings({
  libraryRoot,
  libraryRootPath,
}: {
  readonly libraryRoot?: string;
  readonly libraryRootPath?: string;
}) {
  const [status, setStatus] = useState<SyncStatus | null>(null);
  const latestStatus = useRef<SyncStatus | null>(null);
  const selectedRoot = useRef(libraryRoot);
  selectedRoot.current = libraryRoot;
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [discoveryFailed, setDiscoveryFailed] = useState(false);
  const [role, setRole] = useState<LanSyncRole>("peer");
  const [address, setAddress] = useState("");
  const [localAddresses, setLocalAddresses] = useState<readonly string[] | null>(null);
  const [hosts, setHosts] = useState<readonly DiscoveredHost[]>([]);
  const [authorizedPeers, setAuthorizedPeers] = useState<readonly SyncPeer[]>([]);
  const [pairingCodeState, setPairingCodeState] = useState<SyncPairingCode | null>(null);
  const [pairingCode, setPairingCode] = useState("");
  const [peerAddress, setPeerAddress] = useState("");
  const [recoveryReceipt, setRecoveryReceipt] = useState<string | null>(null);

  const acceptStatus = useCallback((next: SyncStatus) => {
    if (next.enabled && selectedRoot.current && next.localRoot !== selectedRoot.current) return;
    if (compareSyncStatus(latestStatus.current, next) === "stale") return;
    latestStatus.current = next;
    setStatus(next);
  }, []);

  useEffect(() => {
    let current = true;
    setStatus(null);
    setLoading(true);
    const stop = lanSyncAdapter.subscribeStatus(
      (next) => {
        acceptStatus(next);
        setLoading(false);
      },
      (cause) => setError(errorMessage(cause)),
    );
    void lanSyncAdapter
      .status()
      .then((next) => {
        if (!current) return;
        acceptStatus(next);
        setLoading(false);
      })
      .catch((cause: unknown) => {
        if (current) {
          setError(errorMessage(cause));
          setLoading(false);
        }
      });
    return () => {
      current = false;
      stop();
    };
  }, [libraryRoot, acceptStatus]);

  useEffect(() => {
    let current = true;
    void lanSyncAdapter
      .localLanAddresses()
      .then((found) => {
        if (!current) return;
        const addresses = Array.isArray(found) ? found : [];
        setLocalAddresses(addresses);
        setAddress((selected) => selected.trim() || addresses[0] || "");
      })
      .catch(() => {
        if (!current) return;
        setLocalAddresses([]);
      });
    return () => {
      current = false;
    };
  }, []);

  async function run(action: () => Promise<SyncStatus>) {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      acceptStatus(await action());
    } catch (cause) {
      setError(errorMessage(cause));
      // Read back native state because a failed command may still report a
      // terminal state transition through sync://status.
      void lanSyncAdapter
        .status()
        .then(acceptStatus)
        .catch(() => undefined);
    } finally {
      setBusy(false);
    }
  }

  function leaveCurrentSync() {
    if (busy) return;
    const impact =
      status?.role === "host"
        ? "本机会退出主机服务、解除设备配对并清除访问凭据；其他设备将无法继续与这份音乐库同步。"
        : "本机会清除当前主机绑定和访问凭据，之后不再与这份音乐库同步。";
    const confirmed = window.confirm(
      `${impact} 本地音乐库、音乐和歌单都会保留，本机可继续作为普通本地音乐库使用。确定解除同步吗？`,
    );
    if (!confirmed) return;
    void run(lanSyncAdapter.leaveSync);
  }

  async function discover() {
    setError(null);
    setDiscoveryFailed(false);
    try {
      setHosts(await lanSyncAdapter.discoverHosts());
    } catch (cause) {
      setHosts([]);
      setDiscoveryFailed(true);
      setError(errorMessage(cause));
    }
  }

  async function submitPairingCode() {
    const code = pairingCode.trim();
    const host = peerAddress.trim();
    if (!code || !host) return;
    await run(async () => {
      const nextStatus = await lanSyncAdapter.requestPairing(code, host);
      setPairingCode("");
      setPeerAddress("");
      return nextStatus;
    });
  }

  async function recoverRestoredHost() {
    if (busy) return;
    const confirmed = window.confirm(
      "这会停止当前主机会话、归档待处理修改和冲突，并为恢复后的音乐库创建新同步纪元。其他设备需要重新配对。请确认已选中正确的音乐库。",
    );
    if (!confirmed) return;
    setBusy(true);
    setError(null);
    setRecoveryReceipt(null);
    try {
      const archive = await lanSyncAdapter.recoverRestoredHost();
      setRecoveryReceipt(
        `恢复完成：保留 ${archive.pendingCount} 项待处理修改和 ${archive.conflictCount} 项冲突。请使用新验证码重新配对设备。`,
      );
      acceptStatus(await lanSyncAdapter.status());
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setBusy(false);
    }
  }

  // 撤销返回 void 而非 SyncStatus：凭据删除不改变同步状态，但主机设备会话在
  // 途时由原生侧实时拒绝。失败仅提示，状态列表靠 5 秒轮询自行收敛。
  async function revokePeer(deviceId: string, displayName: string) {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await lanSyncAdapter.revokeDevice(deviceId);
      setAuthorizedPeers((peers) => peers.filter((peer) => peer.deviceId !== deviceId));
    } catch (cause) {
      setError(`撤销设备「${displayName}」失败：${errorMessage(cause)}`);
    } finally {
      setBusy(false);
    }
  }

  function selectRole(nextRole: LanSyncRole) {
    setRole(nextRole);
    // Keep the temporary code only while this pairing flow is visible.
    setPairingCodeState(null);
    setPairingCode("");
    setPeerAddress("");
  }

  const active = status?.enabled === true;
  const paused = status?.state === "paused";
  const hostMode = active ? status?.role === "host" : role === "host";
  const canDiscoverHosts = !loading && !active && role === "peer";
  const ownHostAddresses = (() => {
    const currentAddress = status?.role === "host" ? status.address : hostMode ? address : "";
    if (!currentAddress) return localAddresses ?? [];
    try {
      const endpoint = new URL(
        currentAddress.includes("://") ? currentAddress : `https://${currentAddress}:50826`,
      );
      return [endpoint.hostname, ...(localAddresses ?? [])];
    } catch {
      return localAddresses ?? [];
    }
  })();
  const visibleHosts = hosts.filter(
    (host) =>
      host.port !== 50826 ||
      !host.addresses.some((candidate) => ownHostAddresses.includes(candidate)),
  );

  useEffect(() => {
    let stopped = false;
    let refreshTimer: number | undefined;

    async function refreshPairingCode() {
      try {
        const nextCode = await lanSyncAdapter.createPairingCode();
        if (stopped) return;
        setPairingCodeState(nextCode);
        refreshTimer = window.setTimeout(
          () => void refreshPairingCode(),
          Math.max(0, nextCode.expiresAtUnixMs - Date.now()),
        );
      } catch (cause) {
        if (stopped) return;
        setError(`验证码刷新失败：${errorMessage(cause)}`);
        refreshTimer = window.setTimeout(() => void refreshPairingCode(), 10_000);
      }
    }

    if (active && status?.role === "host") {
      setPairingCodeState(null);
      void refreshPairingCode();
    } else {
      setPairingCodeState(null);
      setPairingCode("");
      setPeerAddress("");
    }

    return () => {
      stopped = true;
      if (refreshTimer !== undefined) window.clearTimeout(refreshTimer);
    };
  }, [active, status?.role]);

  useEffect(() => {
    if (!active || status?.role !== "host") {
      setAuthorizedPeers([]);
      return;
    }
    let current = true;
    const refresh = () => {
      void lanSyncAdapter
        .authorizedPeers()
        .then((peers) => {
          if (current) setAuthorizedPeers(peers);
        })
        .catch(() => undefined);
    };
    refresh();
    const timer = window.setInterval(refresh, 5_000);
    return () => {
      current = false;
      window.clearInterval(timer);
    };
  }, [active, status?.role]);

  return (
    <section className="settings-section" aria-labelledby="lan-sync-heading">
      <header className="settings-section-head">
        <h2 id="lan-sync-heading">局域网音乐库同步</h2>
        <p className="setting-help lan-sync-intro">
          音乐库目录：
          <span
            className="lan-sync-library-path"
            title={libraryRootPath}
            data-selectable-text={libraryRootPath ? "" : undefined}
          >
            {libraryRootPath || "尚未选择音乐目录"}
          </span>
        </p>
      </header>
      {active && status?.role === "host" ? (
        <div className="setting-row lan-sync-host-service-row">
          <div className="storage-value">
            <strong>主机服务</strong>
            <span className="setting-help">
              停止服务会保留配对关系与已下载媒体缓存；重新启动后，其他设备即可再次连接。
            </span>
            <span className="setting-help">
              想要彻底退出局域网同步，请使用下方“解除同步”；两者影响范围不同。
            </span>
          </div>
          <button
            type="button"
            className="btn"
            disabled={busy}
            onClick={() => void run(lanSyncAdapter.hostStop)}
          >
            停止主机服务
          </button>
        </div>
      ) : null}
      {!active && status?.sessionIntent === "stopped" && status?.libraryId ? (
        <div className="setting-row" data-testid="lan-sync-stopped-hint">
          <div className="storage-value">
            <strong>同步已停止</strong>
            <span className="setting-help">
              配对关系与已下载媒体缓存已保留；重新启动即可继续，不会重新传输已有内容。
            </span>
          </div>
        </div>
      ) : null}
      {status?.restoreExhausted ? (
        <div className="setting-row" data-testid="lan-sync-restore-exhausted">
          <div className="storage-value">
            <strong>自动恢复未成功</strong>
            <span className="setting-help">
              已停止自动重试。请确认主机在线且处于同一局域网，然后手动重试。
            </span>
          </div>
          <button
            type="button"
            className="btn"
            disabled={busy}
            onClick={() => void run(lanSyncAdapter.restoreRetry)}
            data-testid="lan-sync-restore-retry"
          >
            重试恢复
          </button>
        </div>
      ) : null}
      {active ? (
        <div className="setting-row lan-sync-unlink-row">
          <div className="storage-value">
            <strong>解除同步</strong>
            <span className="setting-help">
              清除本机的同步绑定、设备凭据和该绑定的传输缓存；本地音乐库、音乐和歌单会保留，可继续独立使用。
            </span>
          </div>
          <button
            type="button"
            className="btn lan-sync-unlink"
            disabled={busy}
            onClick={leaveCurrentSync}
          >
            解除同步…
          </button>
        </div>
      ) : null}
      <div className={`setting-row lan-sync-status-row${active ? " is-active" : ""}`}>
        <div className="storage-value">
          <strong>同步状态</strong>
          <span className="setting-help" data-testid="lan-sync-state" aria-live="polite">
            {describeStatus(status, loading)}
          </span>
          {status?.address ? (
            <span className="setting-help lan-sync-address">连接地址：{status.address}</span>
          ) : null}
        </div>
        <div className="lan-sync-controls">
          {canDiscoverHosts ? (
            <button type="button" className="btn" onClick={() => void discover()} disabled={busy}>
              搜索局域网主机
            </button>
          ) : null}
          {active ? (
            <>
              <button
                type="button"
                className="btn lan-sync-pause"
                disabled={busy}
                onClick={() => void run(paused ? lanSyncAdapter.resume : lanSyncAdapter.pause)}
              >
                {busy ? "正在处理…" : paused ? "继续同步" : "暂停同步"}
              </button>
              <button
                type="button"
                className="lan-sync-manual-action"
                disabled={busy || paused}
                onClick={() => void run(lanSyncAdapter.syncNow)}
                data-testid="lan-sync-now"
              >
                {busy ? "正在同步…" : "立即同步"}
              </button>
            </>
          ) : null}
        </div>
      </div>
      {active && status?.role === "host" ? (
        <>
          <div className="setting-row" aria-label="配对验证码">
            <div className="storage-value">
              <strong>配对新设备</strong>
              <span className="setting-help">其他设备输入主机 IP 和验证码即可加入。</span>
              <span className="setting-help">验证码每 10 分钟自动刷新。</span>
            </div>
            <code
              aria-label="主机配对验证码"
              className="setting-code"
              data-selectable-text={pairingCodeState?.code ? "" : undefined}
            >
              {pairingCodeState?.code ?? "······"}
            </code>
          </div>
          <div className="setting-row lan-sync-peers-row">
            <div className="storage-value">
              <strong>已加入的设备（{authorizedPeers.length}）</strong>
              <span className="setting-help">设备列表每 5 秒刷新。</span>
            </div>
            <ul className="lan-sync-peers" aria-label="已加入的设备" data-testid="lan-sync-peers">
              {authorizedPeers.length === 0 ? (
                <li className="lan-sync-host-empty">还没有设备加入</li>
              ) : (
                authorizedPeers.map((peer) => (
                  <li className="lan-sync-peer" key={peer.deviceId}>
                    <span className="lan-sync-host-name">{peer.displayName}</span>
                    <span className="lan-sync-host-address">设备 ID：{peer.deviceId}</span>
                    <button
                      type="button"
                      className="btn"
                      disabled={busy}
                      aria-label={`撤销设备 ${peer.displayName}`}
                      data-testid={`lan-sync-revoke-${peer.deviceId}`}
                      onClick={() => void revokePeer(peer.deviceId, peer.displayName)}
                    >
                      撤销设备
                    </button>
                  </li>
                ))
              )}
            </ul>
          </div>
        </>
      ) : null}
      {hostMode && libraryRoot ? <SyncConflictsPanel libraryRoot={libraryRoot} /> : null}
      {canDiscoverHosts ? (
        <div className="setting-row lan-sync-discovered-row">
          <div className="storage-value">
            <strong>已发现的主机</strong>
            <span className="setting-help">搜索失败时，可直接输入主机 IP。</span>
          </div>
          <ul aria-label="已发现的主机" data-testid="lan-sync-hosts" className="lan-sync-hosts">
            {visibleHosts.length === 0 ? (
              <li className="lan-sync-host-empty">
                {discoveryFailed
                  ? "搜索失败，请在下方输入主机 IP 和验证码加入。"
                  : "尚未发现其他主机"}
              </li>
            ) : (
              visibleHosts.map((host) => (
                <li className="lan-sync-host" key={`${host.name}-${host.port}`}>
                  <span className="lan-sync-host-name">{host.name}</span>
                  <span className="lan-sync-host-address">
                    {host.addresses.join(", ")}:{host.port}
                  </span>
                  {host.addresses[0] ? (
                    <button
                      type="button"
                      className="btn"
                      disabled={busy}
                      aria-label={`使用主机 ${host.name} 的地址`}
                      onClick={() => {
                        const hostAddress = [...host.addresses].sort(
                          (left, right) => Number(left.includes(":")) - Number(right.includes(":")),
                        )[0];
                        setPeerAddress(hostAddress);
                        setRole("peer");
                      }}
                    >
                      使用此主机地址
                    </button>
                  ) : null}
                </li>
              ))
            )}
          </ul>
        </div>
      ) : null}
      {!active ? (
        <>
          <div className="setting-row">
            <div className="storage-value">
              <strong>启动同步服务</strong>
              <span className="setting-help">
                主机监听所选局域网 IP 的 50826 端口，其他设备通过 IP 和验证码加入。
              </span>
              <span className="setting-help">
                主机与加入设备可直接互切：切换时会自动解除原同步关系，本地音乐库保留。
              </span>
            </div>
            <div className="setting-choices" role="radiogroup" aria-label="同步角色">
              {(["host", "peer"] as const).map((nextRole) => (
                <label className="setting-choice" key={nextRole}>
                  <input
                    type="radio"
                    name="lan-sync-role"
                    checked={role === nextRole}
                    onChange={() => selectRole(nextRole)}
                  />
                  {nextRole === "host" ? "主机" : "加入设备"}
                </label>
              ))}
            </div>
          </div>
          {role === "host" ? (
            <div className="setting-row">
              <label className="storage-value" htmlFor="lan-sync-address">
                <strong>本机局域网 IP</strong>
                <span className="setting-help">只需输入局域网 IP；服务使用端口 50826。</span>
                <span className="setting-help" aria-live="polite">
                  {localAddresses === null
                    ? "正在识别本机局域网地址…"
                    : localAddresses.length > 0
                      ? `已自动识别 ${localAddresses.length} 个地址；可从输入建议中切换。`
                      : "未识别到局域网地址，请手动填写当前网络的 IP。"}
                </span>
              </label>
              <input
                id="lan-sync-address"
                list="lan-sync-local-addresses"
                value={address}
                onChange={(event) => setAddress(event.currentTarget.value)}
                placeholder="192.168.1.20"
              />
              <datalist id="lan-sync-local-addresses">
                {localAddresses?.map((candidate) => (
                  <option key={candidate} value={candidate} />
                ))}
              </datalist>
            </div>
          ) : null}
          {role === "host" ? (
            <div className="setting-row">
              <div className="storage-value">
                <strong>从备份恢复主机</strong>
                <span className="setting-help">
                  仅在主机音乐库从旧备份恢复后使用。该操作会创建新同步纪元并要求所有设备重新配对。
                </span>
              </div>
              <button
                type="button"
                className="btn"
                disabled={busy}
                onClick={() => void recoverRestoredHost()}
                data-testid="lan-sync-recover-host"
              >
                恢复主机备份
              </button>
            </div>
          ) : null}
          {role === "host" ? (
            <div className="setting-row">
              <span className="storage-value">
                <strong>启动后自动显示配对验证码，每 10 分钟刷新</strong>
              </span>
              <button
                type="button"
                className="btn btn-primary"
                disabled={busy || !address.trim()}
                onClick={() => void run(() => lanSyncAdapter.hostStart(address.trim()))}
                data-testid="lan-sync-start"
              >
                {busy ? "正在启动…" : "启动主机"}
              </button>
            </div>
          ) : (
            <>
              <div className="setting-row">
                <label className="storage-value" htmlFor="lan-sync-peer-address">
                  <strong>主机 IP</strong>
                  <span className="setting-help">
                    输入主机显示的局域网 IP。连接成功后会交换并固定 TLS 身份材料。
                  </span>
                </label>
                <input
                  id="lan-sync-peer-address"
                  value={peerAddress}
                  onChange={(event) => setPeerAddress(event.currentTarget.value)}
                  placeholder="192.168.1.20"
                />
              </div>
              <div className="setting-row">
                <label className="storage-value" htmlFor="lan-sync-pairing-code">
                  <strong>六位验证码</strong>
                  <span className="setting-help">
                    设备名称会自动读取系统名称，验证码通过后直接连接主机。
                  </span>
                </label>
                <input
                  id="lan-sync-pairing-code"
                  value={pairingCode}
                  onChange={(event) =>
                    setPairingCode(event.currentTarget.value.replace(/\D/g, "").slice(0, 6))
                  }
                  inputMode="numeric"
                  maxLength={6}
                  autoComplete="one-time-code"
                  placeholder="123456"
                />
              </div>
              <div className="setting-row">
                <span className="storage-value">
                  <strong>加入主机</strong>
                </span>
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={busy || pairingCode.trim().length !== 6 || !peerAddress.trim()}
                  onClick={() => void submitPairingCode()}
                >
                  {busy ? "正在配对…" : "加入"}
                </button>
              </div>
            </>
          )}
        </>
      ) : null}
      {error ? (
        <div className="settings-note" role="alert">
          {error}
        </div>
      ) : null}
      {recoveryReceipt ? (
        <div className="settings-note" role="status" data-testid="lan-sync-recovery-receipt">
          {recoveryReceipt}
        </div>
      ) : null}
    </section>
  );
}

function errorMessage(cause: unknown): string {
  const key =
    cause instanceof Error
      ? cause.message
      : typeof cause === "string"
        ? cause
        : typeof cause === "object" && cause !== null
          ? "messageKey" in cause && typeof cause.messageKey === "string"
            ? cause.messageKey
            : "message_key" in cause && typeof cause.message_key === "string"
              ? cause.message_key
              : undefined
          : undefined;
  return key ? `同步操作失败：${syncErrorText(key)}` : "同步操作失败，未确认任何数据已传输。";
}

function syncErrorText(key: string): string {
  const messages: Record<string, string> = {
    "sync.unconfigured": "同步服务尚未完成安全配置。",
    "sync.invalidAddress": "请输入有效的局域网 IP 地址。",
    "sync.libraryUnavailable": "当前音乐目录不可用。请确认目录仍可访问后重试同步。",
    "sync.libraryConflict":
      "主机中的部分歌曲已属于另一份本地音乐目录。请在设置中切回之前同步使用的目录，再重新加入主机。",
    "sync.remoteApplyFailed":
      "主机发来的变更无法写入本机音乐库。请重试一次；若仍失败，请重启两端 Echo 后再次同步。",
    "sync.localStateFailed":
      "本机同步账本读写失败，与音乐目录是否可访问无关。请重启 Echo 后重试同步。",
    "sync.busy": "同步服务正在处理其他操作。",
    "sync.predecessorPending":
      "主机仍未接受本机的一条待发变更，自动对齐两端同步顺序后依旧失败。请确认两端都已更新到当前版本再重试；若仍失败，请提供两端同步日志。",
    "sync.resourcePublicationPending":
      "同步记录已收到，但媒体资源尚未完成发布。请检查两端磁盘空间和媒体目录权限后重试。",
    "sync.bindFailed": "无法监听该局域网地址，请从自动识别的地址中选择当前网络地址。",
    "sync.discoveryFailed": "局域网主机发现失败。",
    "sync.pairingCodeInvalid":
      "无法加入主机，请检查 IP 和六位验证码是否正确、是否过期，以及主机是否正在运行。",
    "sync.pairingRequestRejected": "主机拒绝了配对请求，请确认两端 Echo 构建兼容。",
    "sync.pairingRateLimited": "主机暂时限制了配对请求，请稍后再试。",
    "sync.pairingHostUnavailable": "主机未能登记设备凭据，请检查主机本地授权数据和凭据库。",
    "sync.pairingConnectionFailed": "配对期间与主机的网络或 TLS 连接失败。",
    "sync.pairingProtocolFailed": "主机返回了无法识别的配对响应，请确认两端 Echo 构建兼容。",
    "sync.connectionFailed": "连接同步主机失败，请确认主机仍在运行且两台设备在同一局域网。",
    "sync.hostUnavailable": "同步主机当前不可用，请检查主机同步服务和安全存储。",
    "sync.authorizationFailed": "同步主机拒绝了设备授权，请重新加入主机。",
    "sync.hostRejected": "同步主机拒绝了同步请求，请检查主机状态和配对关系。",
    "sync.bindingMismatch": "两端当前同步的音乐库或同步纪元不一致，请确认已加入同一主机音乐库。",
    "sync.resourceUnavailable":
      "同步所需的媒体资源暂不可用，本机待同步修改已保留。请确认主机歌曲文件可访问，并在两端更新 Echo 后重试同步。",
    "sync.resourceMismatch":
      "歌曲文件内容与同步记录不一致。请先在附属机重新扫描该歌曲，再重试同步；如果仍失败，请重新配对并检查主机存储状态。",
    "sync.mutationRejected":
      "主机未接受这条歌曲变更，可能是本机同步历史与主机不一致。请更新两端 Echo 后重试。",
    "sync.rateLimited": "主机暂时限制了本机同步请求，请稍后重试。",
    "sync.checkpointMismatch":
      "Mac 与 Windows 主机记录的同步进度不一致。请确认两端 Echo 版本一致；若持续出现，请提供两端同步日志。",
    "sync.snapshotRequired":
      "同步主机已回收本机记录的旧同步进度，正在从主机快照重新同步。请保持两端 Echo 运行并等待完成；若仍失败，请更新两端 Echo。",
    "sync.protocolFailed": "同步主机返回了不兼容或无效数据，请确认两端 Echo 版本一致。",
    "sync.workerFailed": "同步服务遇到错误。",
    "sync.pairingPending": "配对正在处理中，请稍后重试。",
    "sync.hostConflictsUnavailable": "只有当前音乐库的同步主机可以查看冲突记录。",
    "sync.conflictUnavailable": "这条冲突记录已不可用，请刷新冲突列表后重试。",
  };
  return messages[key] ?? key;
}
