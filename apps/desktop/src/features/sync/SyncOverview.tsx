import { useCallback, useRef, useState, type RefObject } from "react";

import { Icon } from "../../app/Icon";
import type { SyncStatus } from "../../ipc/ipc-types.generated";
import { lanSyncAdapter } from "./lanSyncAdapter";
import { describeStatus } from "./lanSyncText";
import { objectStoreSyncAdapter } from "./objectStoreSyncAdapter";
import { objectStoreSyncErrorText, phaseText, syncStateText } from "./objectStoreSyncText";
import { SyncDetailDialog, type SyncDetailKind } from "./SyncDetailDialog";
import { compareSyncStatus } from "./syncStatusOrder";
import { useSyncOverviewStatus } from "./useSyncOverviewStatus";

function lanReadError(): string {
  return "无法读取同步服务状态";
}

function lanTone(status: SyncStatus | null, error: string | null): string {
  if (error || status?.state === "failed" || status?.restoreExhausted) return "pill-warn";
  if (!status?.enabled) return "pill-muted";
  if (status.state === "paused" || status.state === "restoring") return "pill-accent";
  return "pill-success";
}

function objectStoreTone(syncState: string | undefined, error: string | null): string {
  if (error) return "pill-warn";
  switch (syncState) {
    case "complete":
    case "idle":
      return "pill-success";
    case "saved":
    case "transferring":
      return "pill-accent";
    case "waiting":
    case "pending":
    case "conflict":
    case "authorization_required":
    case "offline":
    case "error":
      return "pill-warn";
    default:
      return "pill-muted";
  }
}

function SyncSummaryCard({
  id,
  title,
  icon,
  badge,
  tone,
  description,
  meta,
  loading,
  error,
  triggerRef,
  onOpen,
}: {
  readonly id: string;
  readonly title: string;
  readonly icon: string;
  readonly badge: string;
  readonly tone: string;
  readonly description: string;
  readonly meta: string;
  readonly loading: boolean;
  readonly error: string | null;
  readonly triggerRef: RefObject<HTMLButtonElement>;
  readonly onOpen: () => void;
}) {
  return (
    <button
      type="button"
      id={id}
      data-testid={id}
      className="sync-summary-card"
      aria-haspopup="dialog"
      aria-label={`${title}，${badge}，查看详情`}
      aria-busy={loading}
      ref={triggerRef}
      onClick={onOpen}
    >
      <span className="sync-card-icon" aria-hidden="true">
        <Icon name={icon} />
      </span>
      <span className="sync-card-body">
        <span className="sync-card-title-row">
          <h3>{title}</h3>
          <span className={`pill ${tone}`} data-testid={`${id}-status`}>
            {badge}
          </span>
        </span>
        <span className="sync-card-desc">{description}</span>
        <span className="sync-card-meta" title={meta}>
          {meta}
        </span>
        {error ? (
          <span className="sync-card-error" role="alert">
            {error}
          </span>
        ) : null}
      </span>
      <span className="sync-card-entry" aria-hidden="true">
        查看详情
        <Icon name="chevronRight" />
      </span>
    </button>
  );
}

export function SyncOverview({
  libraryRoot,
  libraryRootPath,
}: {
  readonly libraryRoot?: string;
  readonly libraryRootPath?: string;
}) {
  const [activeDetail, setActiveDetail] = useState<SyncDetailKind | null>(null);
  const lanCard = useRef<HTMLButtonElement>(null);
  const objectStoreCard = useRef<HTMLButtonElement>(null);
  const selectedRoot = useRef(libraryRoot);
  selectedRoot.current = libraryRoot;
  const acceptLanStatus = useCallback((current: SyncStatus | null, next: SyncStatus) => {
    if (next.enabled && selectedRoot.current && next.localRoot !== selectedRoot.current) {
      return false;
    }
    return compareSyncStatus(current, next) !== "stale";
  }, []);
  const lan = useSyncOverviewStatus(lanSyncAdapter, libraryRoot, lanReadError, acceptLanStatus);
  const objectStore = useSyncOverviewStatus(
    objectStoreSyncAdapter,
    libraryRoot,
    objectStoreSyncErrorText,
  );

  const lanRole = !lan.status
    ? "角色未知"
    : !lan.status.enabled
      ? "未启用"
      : lan.status.role === "host"
        ? "主机"
        : "加入设备";
  const lanMeta = lan.loading
    ? "正在读取原生状态…"
    : lan.error && !lan.status
      ? "可打开详情管理同步"
      : lan.status?.address
        ? `连接地址：${lan.status.address}`
        : lan.status?.enabled
          ? "可查看配对设备、传输进度与冲突"
          : lan.status?.libraryId
            ? "配对关系已保留，可在详情中重新启动"
            : "开启后才连接局域网内的其他 Echo 设备";
  const objectStoreStatus = objectStore.status;
  const config = objectStoreStatus?.config;
  const objectStorePhase = objectStoreStatus ? phaseText(objectStoreStatus.phase) : "未配置";
  const objectStoreEnabled = objectStoreStatus?.enabled ? "已启用" : "尚未启用";
  const objectStoreMeta = objectStore.loading
    ? "正在读取原生状态…"
    : objectStore.error && !objectStoreStatus
      ? "可打开详情重试读取并管理同步"
      : config
        ? `${config.region} · ${objectStorePhase} · ${objectStoreEnabled}`
        : "配置端点与凭据后可启用";

  return (
    <>
      <header className="settings-module-head">
        <h2>同步</h2>
        <p>选择局域网同步或对象存储同步，管理配置、同步状态和冲突处理。</p>
      </header>
      <div className="sync-rule-note" role="note">
        <Icon name="info" />
        <span>
          同步只在用户主动开启后建立连接；未启用时不会发送任何数据。概览仅读取现有状态，不会启动同步服务。
        </span>
      </div>
      <div className="sync-summary-list" role="group" aria-label="同步方式">
        <SyncSummaryCard
          id="sync-card-lan"
          title="局域网同步"
          icon="wifi"
          badge={describeStatus(lan.status, lan.loading)}
          tone={lanTone(lan.status, lan.error)}
          description={`${lanRole} · 适合同一 Wi-Fi 下的电脑之间直接同步`}
          meta={lanMeta}
          loading={lan.loading}
          error={lan.error}
          triggerRef={lanCard}
          onOpen={() => setActiveDetail("lan")}
        />
        <SyncSummaryCard
          id="sync-card-object-store"
          title="对象存储同步"
          icon="cloud"
          badge={
            objectStore.loading
              ? "正在读取…"
              : objectStore.status
                ? syncStateText(objectStore.status.syncState)
                : "状态读取失败"
          }
          tone={objectStoreTone(objectStore.status?.syncState, objectStore.error)}
          description={
            config
              ? `${config.origin} · ${config.bucket}/${config.prefix}`
              : "支持 S3 兼容对象存储，适合跨网络长期同步"
          }
          meta={objectStoreMeta}
          loading={objectStore.loading}
          error={objectStore.error}
          triggerRef={objectStoreCard}
          onOpen={() => setActiveDetail("object-store")}
        />
      </div>
      {activeDetail ? (
        <SyncDetailDialog
          key={activeDetail}
          kind={activeDetail}
          libraryRoot={libraryRoot}
          libraryRootPath={libraryRootPath}
          triggerRef={activeDetail === "lan" ? lanCard : objectStoreCard}
          onClose={() => setActiveDetail(null)}
        />
      ) : null}
    </>
  );
}
