import { useEffect, useRef, useState } from "react";

import type {
  ObjectStoreCleanupReportDto,
  ObjectStoreInventoryDto,
  ObjectStoreRepairInspectionDto,
  ObjectStoreRepairOutcomeDto,
  ObjectStoreRepairReasonDto,
  ObjectStoreRepairTargetDto,
  ObjectStoreSpaceAmountDto,
} from "../../ipc/ipc-types.generated";
import type { ObjectStoreSyncAdapter } from "./objectStoreSyncAdapter";
import { ObjectStoreCopyButton } from "./ObjectStoreSyncShared";
import {
  actionOutcomeText,
  formatBytes,
  formatTimestamp,
  messageText,
  objectStoreSyncErrorText,
  repairReasonText,
} from "./objectStoreSyncText";

function keyOrFallback(key: string, fallback: string): string {
  return messageText(key) ?? fallback;
}

export function ObjectStoreRepairPanel({
  adapter,
  onRefreshStatus,
}: {
  readonly adapter: ObjectStoreSyncAdapter;
  readonly onRefreshStatus: () => void;
}) {
  const [mode, setMode] = useState<"song" | "digest">("song");
  const [songId, setSongId] = useState("");
  const [digest, setDigest] = useState("");
  const [byteLen, setByteLen] = useState("");
  const [reason, setReason] = useState<ObjectStoreRepairReasonDto | "">("");
  const [inspection, setInspection] = useState<ObjectStoreRepairInspectionDto | null>(null);
  const [outcome, setOutcome] = useState<ObjectStoreRepairOutcomeDto | null>(null);
  const [busy, setBusy] = useState<"inspect" | "confirm" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const requestRef = useRef(0);

  useEffect(
    () => () => {
      requestRef.current += 1;
    },
    [],
  );

  function buildTarget(): ObjectStoreRepairTargetDto | null {
    if (mode === "song") {
      const trimmed = songId.trim();
      if (trimmed === "") {
        setError("请输入同库歌曲 ID。");
        return null;
      }
      return { kind: "song", songId: trimmed };
    }
    const normalized = digest.trim().toLowerCase();
    if (!/^[0-9a-f]{64}$/.test(normalized)) {
      setError("请输入 64 位十六进制完整资源摘要。");
      return null;
    }
    let parsedLength: number | null = null;
    if (byteLen.trim() !== "") {
      if (!/^\d+$/.test(byteLen.trim()) || Number(byteLen.trim()) <= 0) {
        setError("字节长度必须是正整数。");
        return null;
      }
      parsedLength = Number(byteLen.trim());
    }
    return {
      kind: "digest",
      digest: normalized,
      byteLen: parsedLength,
      reason: reason === "" ? null : reason,
    };
  }

  async function inspect() {
    setError(null);
    setNotice(null);
    setOutcome(null);
    const target = buildTarget();
    if (target === null) return;
    const id = ++requestRef.current;
    setBusy("inspect");
    try {
      const next = await adapter.repairInspect(target);
      if (id !== requestRef.current) return;
      setInspection(next);
    } catch (cause) {
      if (id !== requestRef.current) return;
      setInspection(null);
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  async function confirmRepair() {
    if (
      !inspection ||
      !inspection.canRepair ||
      inspection.permissionLost ||
      inspection.unavailable
    ) {
      return;
    }
    const id = ++requestRef.current;
    setBusy("confirm");
    setError(null);
    setNotice(null);
    try {
      const result = await adapter.repairConfirm(inspection.inspectionId, true);
      if (id !== requestRef.current) return;
      setOutcome(result);
      setNotice(actionOutcomeText(result.outcome));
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
      aria-labelledby="object-store-repair-title"
    >
      <header className="settings-section-head">
        <h3 id="object-store-repair-title">按曲目或摘要定向修复</h3>
        <p>
          选择同库歌曲或粘贴完整资源摘要，先核对库、用途、引用和本机原件；定向修复不需要也不暴露删除权限。
        </p>
      </header>
      <div className="setting-choices" role="radiogroup" aria-label="修复目标类型">
        <label className="setting-choice">
          <input
            type="radio"
            name="repair-target-mode"
            checked={mode === "song"}
            onChange={() => setMode("song")}
          />
          同库歌曲
        </label>
        <label className="setting-choice">
          <input
            type="radio"
            name="repair-target-mode"
            checked={mode === "digest"}
            onChange={() => setMode("digest")}
          />
          完整资源摘要
        </label>
      </div>
      {mode === "song" ? (
        <div className="setting-row object-store-form-row">
          <label className="storage-value" htmlFor="object-store-repair-song">
            <strong>同库歌曲 ID</strong>
            <input
              id="object-store-repair-song"
              type="text"
              value={songId}
              onChange={(event) => setSongId(event.target.value)}
              disabled={busy !== null}
              placeholder="粘贴或选择同库歌曲 ID"
            />
          </label>
        </div>
      ) : (
        <div className="setting-row object-store-form-row">
          <label className="storage-value" htmlFor="object-store-repair-digest">
            <strong>完整资源摘要（BLAKE3）</strong>
            <input
              id="object-store-repair-digest"
              type="text"
              value={digest}
              onChange={(event) => setDigest(event.target.value)}
              disabled={busy !== null}
              placeholder="64 位十六进制摘要"
            />
          </label>
          <label className="storage-value" htmlFor="object-store-repair-byte-len">
            <strong>字节长度（可选）</strong>
            <input
              id="object-store-repair-byte-len"
              type="text"
              inputMode="numeric"
              value={byteLen}
              onChange={(event) => setByteLen(event.target.value)}
              disabled={busy !== null}
            />
          </label>
          <label className="storage-value" htmlFor="object-store-repair-reason">
            <strong>异常原因（可选）</strong>
            <select
              id="object-store-repair-reason"
              value={reason}
              onChange={(event) => setReason(event.target.value as ObjectStoreRepairReasonDto | "")}
              disabled={busy !== null}
            >
              <option value="">由原生侧核对</option>
              <option value="missing">对象缺失</option>
              <option value="corrupt">对象内容损坏</option>
            </select>
          </label>
        </div>
      )}
      <div className="setting-choices">
        <button
          type="button"
          className="btn btn-primary"
          onClick={() => void inspect()}
          disabled={busy !== null}
          data-testid="object-store-repair-inspect"
        >
          {busy === "inspect" ? "正在核对…" : "检查并核对修复"}
        </button>
        {inspection ? (
          <button
            type="button"
            className="btn"
            disabled={
              busy !== null ||
              !inspection.canRepair ||
              inspection.permissionLost ||
              inspection.unavailable
            }
            onClick={() => void confirmRepair()}
            data-testid="object-store-repair-confirm"
          >
            {busy === "confirm" ? "正在修复…" : "确认定向修复"}
          </button>
        ) : null}
      </div>
      {error ? (
        <p className="settings-note" role="alert" data-testid="object-store-repair-error">
          {error}
        </p>
      ) : null}
      {notice ? (
        <p className="settings-note" role="status" data-testid="object-store-repair-notice">
          {notice}
        </p>
      ) : null}
      {inspection ? (
        <div className="object-store-preview" data-testid="object-store-repair-inspection">
          <p className="setting-help">
            目标：
            {inspection.target.kind === "song"
              ? `歌曲 ${inspection.target.songId}`
              : `摘要 ${inspection.target.digest}`}
          </p>
          <p className="setting-help">
            引用：{inspection.referenceState} · 远端：{inspection.remoteState} · 本机：
            {inspection.localState} · 来源可信：{inspection.trusted ? "是" : "否"}
          </p>
          <p className="setting-help">
            动作：{inspection.action} · 可修复：{inspection.canRepair ? "是" : "否"}
            {inspection.requiredSpaceBytes === null
              ? ""
              : ` · 需要空间 ${formatBytes(inspection.requiredSpaceBytes)}`}
          </p>
          {inspection.permissionLost ? (
            <p className="settings-note object-store-warning" role="alert">
              修复权限已丢失，操作已停止，未删除任何内容。
            </p>
          ) : null}
          {inspection.unavailable ? (
            <p className="settings-note object-store-warning" role="alert">
              修复目标或本机来源当前不可用，请稍后重试或改用完整设备。
            </p>
          ) : null}
          <p className="setting-help">
            {keyOrFallback(inspection.messageKey, "请核对修复目标与所需空间。")}
          </p>
          {inspection.failure ? (
            <div className="object-store-subsection">
              <h4>保存的异常</h4>
              <span className="setting-help">
                库 {inspection.failure.libraryId} · 代次 {inspection.failure.generation} · 根版本{" "}
                {inspection.failure.rootVersion} · 长度 {inspection.failure.byteLen} · 原因{" "}
                {repairReasonText(inspection.failure.reason)}
              </span>
              <span className="setting-help">
                摘要 <span className="object-store-mono">{inspection.failure.digest}</span>
              </span>
              <span className="setting-help">
                物理键 <span className="object-store-mono">{inspection.failure.physicalKey}</span>
              </span>
            </div>
          ) : null}
          <p className="setting-help">
            定向修复只使用修复权限读取、条件创建和发布新原件；不显示、不请求删除权限。
          </p>
        </div>
      ) : null}
      {outcome ? (
        <div className="settings-note" role="status" data-testid="object-store-repair-outcome">
          <strong>{actionOutcomeText(outcome.outcome)}</strong>
          <span>
            状态 {outcome.status}
            {outcome.created === null
              ? ""
              : outcome.created
                ? " · 已创建新原件"
                : " · 复用已有原件"}
            {outcome.rootVersion === null ? "" : ` · 根版本 ${outcome.rootVersion}`}
          </span>
          <span className="setting-help">
            {keyOrFallback(outcome.messageKey, "修复结果已返回。")}
          </span>
          {outcome.permissionLost ? <span role="alert">权限已丢失，未删除任何内容。</span> : null}
          {outcome.unavailable ? <span role="alert">修复目标当前不可用。</span> : null}
          <span className="setting-help">
            摘要 <span className="object-store-mono">{outcome.digest}</span>
          </span>
          <ObjectStoreCopyButton text={outcome.digest} />
        </div>
      ) : null}
    </section>
  );
}

function Amount({
  label,
  amount,
}: {
  readonly label: string;
  readonly amount: ObjectStoreSpaceAmountDto;
}) {
  return (
    <span>
      {label} {amount.objects} 项 · {formatBytes(amount.bytes)}
    </span>
  );
}

export function ObjectStoreInventoryPanel({
  adapter,
  onRefreshStatus,
}: {
  readonly adapter: ObjectStoreSyncAdapter;
  readonly onRefreshStatus: () => void;
}) {
  const [inventory, setInventory] = useState<ObjectStoreInventoryDto | null>(null);
  const [selected, setSelected] = useState<readonly string[]>([]);
  const [busy, setBusy] = useState<"load" | "cleanup" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [report, setReport] = useState<ObjectStoreCleanupReportDto | null>(null);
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
      const next = await adapter.inventory();
      if (id !== requestRef.current) return;
      setInventory(next);
      setSelected([]);
    } catch (cause) {
      if (id !== requestRef.current) return;
      setError(objectStoreSyncErrorText(cause));
    } finally {
      if (id === requestRef.current) setBusy(null);
    }
  }

  function toggleKey(key: string) {
    setSelected((current) =>
      current.includes(key) ? current.filter((item) => item !== key) : [...current, key],
    );
  }

  async function cleanup(kind: "selected" | "all") {
    if (!inventory || !inventory.cleanupAvailable) return;
    const selection =
      kind === "all"
        ? ({ kind: "all_reclaimable" } as const)
        : ({ kind: "keys", keys: selected } as const);
    if (kind === "selected" && selected.length === 0) {
      setError("请先选择要清理的可回收项。");
      return;
    }
    const scope = kind === "all" ? "全部可回收项" : `${selected.length} 个所选可回收项`;
    const confirmed = window.confirm(
      `确认清理 ${scope}？库 ${inventory.root.libraryId}、代次 ${inventory.root.generation}、版本 ${inventory.root.version}。清理只会删除可回收对象，受保护和未知占用会保留。`,
    );
    if (!confirmed) return;
    const id = ++requestRef.current;
    setBusy("cleanup");
    setError(null);
    setNotice(null);
    try {
      const result = await adapter.inventoryCleanup(inventory.previewId, selection, true);
      if (id !== requestRef.current) return;
      setReport(result);
      setNotice(actionOutcomeText(result.outcome));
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
      aria-labelledby="object-store-inventory-title"
    >
      <header className="settings-section-head">
        <h3 id="object-store-inventory-title">空间盘点</h3>
        <p>
          展示有效、受保护、可回收和未知占用，并单列未完成分段、上传预约、历史页、旧原件、探测对象与桶版本限制；确认范围后才执行安全清理。
        </p>
      </header>
      <div className="setting-choices">
        <button
          type="button"
          className="btn btn-primary"
          onClick={() => void load()}
          disabled={busy !== null}
          data-testid="object-store-inventory-load"
        >
          {busy === "load" ? "正在盘点…" : inventory ? "重新盘点空间" : "盘点空间"}
        </button>
      </div>
      {error ? (
        <p className="settings-note" role="alert" data-testid="object-store-inventory-error">
          {error}
        </p>
      ) : null}
      {notice ? (
        <p className="settings-note" role="status" data-testid="object-store-inventory-notice">
          {notice}
        </p>
      ) : null}
      {inventory ? (
        <div className="object-store-preview" data-testid="object-store-inventory">
          <p className="setting-help">
            {keyOrFallback(inventory.messageKey, "空间盘点已完成。")}
            {inventory.complete ? " · 盘点完整" : " · 盘点不完整"}
            {inventory.failure ? ` · 失败：${inventory.failure.kind}` : ""}
          </p>
          <div className="object-store-subsection">
            <h4>库与根</h4>
            <span className="setting-help">
              库 {inventory.root.libraryId} · 代次 {inventory.root.generation} · 版本{" "}
              {inventory.root.version} · 发布点 {inventory.root.publishId}
            </span>
            <span className="setting-help">
              资源空间 {inventory.root.resourceSpaceId} · 模式 {inventory.root.mode}
              {inventory.root.maintenanceTaskId
                ? ` · 维护任务 ${inventory.root.maintenanceTaskId}（${inventory.root.maintenancePurpose ?? "未知用途"}）`
                : ""}
            </span>
          </div>
          <div className="object-store-subsection">
            <h4>远端占用</h4>
            <div className="object-store-buckets">
              <div>
                <span>有效</span>
                <strong>
                  <Amount label="" amount={inventory.remote.effective} />
                </strong>
              </div>
              <div>
                <span>受保护</span>
                <strong>
                  <Amount label="" amount={inventory.remote.protected} />
                </strong>
              </div>
              <div>
                <span>可回收</span>
                <strong>
                  <Amount label="" amount={inventory.remote.reclaimable} />
                </strong>
              </div>
              <div>
                <span>未知</span>
                <strong>
                  <Amount label="" amount={inventory.remote.unknown} />
                </strong>
              </div>
            </div>
          </div>
          {inventory.local ? (
            <div className="object-store-subsection">
              <h4>本机占用</h4>
              <span className="setting-help">
                <Amount label="有效" amount={inventory.local.effective} /> ·{" "}
                <Amount label="受保护" amount={inventory.local.protected} /> ·{" "}
                <Amount label="可回收" amount={inventory.local.reclaimable} /> ·{" "}
                <Amount label="未知" amount={inventory.local.unknown} /> ·{" "}
                <Amount label="回收站" amount={inventory.local.trash} /> · 待处理冲突{" "}
                {inventory.local.pendingConflicts} 项 ·{" "}
                {inventory.local.complete ? "完整" : "不完整"}
              </span>
            </div>
          ) : null}
          <div className="object-store-subsection">
            <h4>限制与附加占用</h4>
            <span className="setting-help">
              未完成分段：
              {inventory.remote.costs.incompleteMultipart.uploads === null
                ? "未知"
                : `${inventory.remote.costs.incompleteMultipart.uploads} 个`}{" "}
              ·{" "}
              {inventory.remote.costs.incompleteMultipart.bytes === null
                ? "大小未知"
                : formatBytes(inventory.remote.costs.incompleteMultipart.bytes)}
            </span>
            <span className="setting-help">
              上传预约：持有 {inventory.remote.costs.claims.held} · 完成{" "}
              {inventory.remote.costs.claims.complete} · 放弃{" "}
              {inventory.remote.costs.claims.abandoned} ·{" "}
              {formatBytes(inventory.remote.costs.claims.bytes)}
            </span>
            <span className="setting-help">
              历史页：
              <Amount label="" amount={inventory.remote.costs.historicalPages} /> · 旧原件：
              <Amount label="" amount={inventory.remote.costs.oldOriginals} /> · 探测对象：
              <Amount label="" amount={inventory.remote.costs.probes} />
            </span>
            <span className="setting-help">
              桶版本：{inventory.remote.costs.bucketVersions.state} · 条目{" "}
              {inventory.remote.costs.bucketVersions.entries === null
                ? "未知"
                : `${inventory.remote.costs.bucketVersions.entries.objects} 项`}{" "}
              · 历史版本{" "}
              {inventory.remote.costs.bucketVersions.history === null
                ? "未知"
                : formatBytes(inventory.remote.costs.bucketVersions.history.bytes)}
            </span>
            <span className="setting-help">
              物理占用：可见逻辑{" "}
              {inventory.remote.physical.visibleLogicalBytes === null
                ? "未知"
                : formatBytes(inventory.remote.physical.visibleLogicalBytes)}{" "}
              · 历史版本{" "}
              {inventory.remote.physical.historicalVersionBytes === null
                ? "未知"
                : formatBytes(inventory.remote.physical.historicalVersionBytes)}{" "}
              · 未完成分段{" "}
              {inventory.remote.physical.incompleteMultipartBytes === null
                ? "未知"
                : formatBytes(inventory.remote.physical.incompleteMultipartBytes)}{" "}
              · 总计{" "}
              {inventory.remote.physical.totalPhysicalBytes === null
                ? "未知"
                : formatBytes(inventory.remote.physical.totalPhysicalBytes)}{" "}
              · 版本控制 {inventory.remote.physical.versioning}
            </span>
            {inventory.limitations.length > 0 ? (
              <ul className="object-store-list">
                {inventory.limitations.map((limitation) => (
                  <li key={limitation}>{limitation}</li>
                ))}
              </ul>
            ) : null}
          </div>
          {inventory.remote.orphans.length > 0 ? (
            <div className="object-store-subsection">
              <h4>孤儿对象</h4>
              <ul className="object-store-list">
                {inventory.remote.orphans.map((orphan) => (
                  <li key={orphan.key}>
                    <span className="object-store-mono" data-selectable-text>
                      {orphan.key}
                    </span>
                    <span className="setting-help">
                      {orphan.kind} · {formatBytes(orphan.bytes)} · {orphan.category}
                      {orphan.protection ? ` · 保护：${orphan.protection}` : ""}
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          ) : null}
          {inventory.remote.unknownKeys.length > 0 ? (
            <div className="object-store-subsection">
              <h4>未知对象（不会清理）</h4>
              <ul className="object-store-list">
                {inventory.remote.unknownKeys.map((item) => (
                  <li key={item.key}>
                    <span className="object-store-mono" data-selectable-text>
                      {item.key}
                    </span>
                    <span className="setting-help">{formatBytes(item.bytes)}</span>
                  </li>
                ))}
              </ul>
            </div>
          ) : null}
          {inventory.remote.candidates.length > 0 ? (
            <div className="object-store-subsection">
              <h4>可清理候选</h4>
              <ul className="object-store-list">
                {inventory.remote.candidates.map((candidate) => (
                  <li key={candidate.key}>
                    <label className="setting-choice">
                      <input
                        type="checkbox"
                        checked={selected.includes(candidate.key)}
                        onChange={() => toggleKey(candidate.key)}
                        disabled={busy !== null || !inventory.cleanupAvailable}
                      />
                      <span className="object-store-mono" data-selectable-text>
                        {candidate.key}
                      </span>
                    </label>
                    <span className="setting-help">
                      {candidate.kind} · {formatBytes(candidate.byteLen)} · 修改时间{" "}
                      {formatTimestamp(candidate.modifiedEpochSecs)}
                    </span>
                  </li>
                ))}
              </ul>
              {inventory.cleanupAvailable ? (
                <div className="setting-choices">
                  <button
                    type="button"
                    className="btn"
                    disabled={busy !== null || selected.length === 0}
                    onClick={() => void cleanup("selected")}
                    data-testid="object-store-inventory-clean-selected"
                  >
                    {busy === "cleanup" ? "正在清理…" : `清理所选（${selected.length}）`}
                  </button>
                  <button
                    type="button"
                    className="btn"
                    disabled={busy !== null}
                    onClick={() => void cleanup("all")}
                    data-testid="object-store-inventory-clean-all"
                  >
                    清理全部可回收项
                  </button>
                </div>
              ) : (
                <p
                  className="settings-note object-store-warning"
                  role="status"
                  data-testid="object-store-inventory-unsupported"
                >
                  安全清理暂不可用：
                  {inventory.unsupportedReason
                    ? keyOrFallback(
                        inventory.unsupportedReason,
                        "当前版本未绑定清理能力（unsupported）。",
                      )
                    : "当前版本未绑定清理能力（unsupported）。"}
                </p>
              )}
            </div>
          ) : null}
        </div>
      ) : null}
      {report ? (
        <div className="settings-note" role="status" data-testid="object-store-inventory-report">
          <strong>{actionOutcomeText(report.outcome)}</strong>
          <span>
            任务 {report.taskId ?? "无"} · 已发出删除 {report.issued.length} 项 · 待确认{" "}
            {report.pending.length} 项 · 剩余 {report.remaining.length} 项
            {report.stop ? ` · 停止原因 ${report.stop}` : ""}
            {report.released ? " · 已释放维护权" : ""}
            {report.recoveryRequired ? " · 需要显式恢复" : ""}
            {report.rootChanged ? " · 根已变化" : ""}
            {report.generationChanged ? " · 代次已变化" : ""}
          </span>
          <span className="setting-help">
            {keyOrFallback(report.messageKey, "清理结果已返回。")}
          </span>
          {report.issued.length > 0 ? (
            <ul className="object-store-list">
              {report.issued.map((item) => (
                <li key={item.key}>
                  <span className="object-store-mono">{item.key}</span> · {item.result}
                </li>
              ))}
            </ul>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}
