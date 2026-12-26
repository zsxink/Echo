import type {
  ObjectStoreActionOutcomeDto,
  ObjectStoreConflictKindDto,
  ObjectStoreFailureKindDto,
  ObjectStoreMappingStatusDto,
  ObjectStorePhaseDto,
  ObjectStoreRecoveryModeDto,
  ObjectStoreRepairReasonDto,
  ObjectStoreSyncState,
  ObjectStoreWaitReasonDto,
} from "../../ipc/ipc-types.generated";

const MESSAGES: Readonly<Record<string, string>> = {
  "error.validation": "输入无效，请检查后重试。",
  "error.permission": "没有执行该操作的权限。",
  "error.unavailable": "服务暂时不可用，请稍后重试。",
  "error.conflict": "内容已发生变化，请重新核对。",
  "error.storage": "本机存储不可用，请检查磁盘和权限。",
  "error.cancelled": "操作已取消。",
  "objectStoreSync.unsupported":
    "当前版本尚未绑定对象存储同步的这项能力（unsupported），没有执行任何更改。",
  "objectStoreSync.unsupported.coreBindingUnavailable":
    "当前版本尚未装配对象存储传输与维护会话；合并预览、首发范围、映射、删除核对、修复和空间盘点暂不可用。",
  "objectStoreSync.noActiveLibrary": "尚未选择音乐库目录。",
  "objectStoreSync.notConfigured": "对象存储同步尚未配置。",
  "objectStoreSync.disabled": "对象存储同步已停用。",
  "objectStoreSync.paused": "对象存储同步已暂停，待处理内容仍保存在本机。",
  "objectStoreSync.authorizationRequired": "需要重新授权或更新对象存储凭据。",
  "objectStoreSync.permissionLost": "权限已丢失，操作已停止；没有删除任何内容。",
  "objectStoreSync.offline": "当前离线，已保存的内容会在恢复连接后继续同步。",
  "objectStoreSync.conflict": "远端内容已变化，请重新核对后再确认。",
  "objectStoreSync.diskFull": "磁盘空间不足，已保留本地内容。",
  "objectStoreSync.previewStale": "预览已失效：本地、远端或容量发生了变化，请重新计算预览。",
  "objectStoreSync.notFound": "目标对象已不存在或不可用，请刷新后重试。",
  "objectStoreSync.shuttingDown": "应用正在退出，暂时不能开始新的同步。",
  "objectStoreSync.runtimeUnavailable": "对象存储同步运行时暂时不可用，请稍后重试。",
  "objectStoreSync.repair": "修复目标或引用已变化，请重新检查后再确认。",
  "objectStoreSync.failure.network": "网络不可用。",
  "objectStoreSync.failure.permissionDenied": "存储服务拒绝了访问权限。",
  "objectStoreSync.failure.conflict": "远端或本地状态已变化。",
  "objectStoreSync.failure.incompatible": "对象存储协议不兼容。",
  "objectStoreSync.failure.authorizationRequired": "需要重新授权。",
  "objectStoreSync.failure.invalid": "对象存储配置无效。",
  "objectStoreSync.failure.vault": "本机安全存储不可用。",
  "objectStoreSync.failure.local": "本机同步任务失败。",
  "objectStoreSync.failure.cancelled": "同步任务已取消。",
  "objectStoreSync.failure.protocol": "对象存储返回了无效响应。",
  "objectStoreSync.failure.repair": "修复未完成。",
  "objectStoreSync.waiting.none": "当前没有等待中的上传。",
  "objectStoreSync.waiting.uploadClaim": "正在等待上传资格或超时接管，稍后会自动继续。",
  "objectStoreSync.waiting.authorizationRequired": "等待更新凭据后继续上传。",
  "objectStoreSync.waiting.maintenance": "存储空间正在维护，暂时不能写入。",
  "objectStoreSync.waiting.conflict": "存在待处理的同步冲突，确认后继续。",
  "objectStoreSync.waiting.offline": "当前离线，等待恢复连接后继续。",
  "objectStoreSync.waiting.permissionLost": "上传权限已丢失，等待重新授权。",
  "objectStoreSync.waiting.diskFull": "磁盘空间不足，等待释放空间后继续。",
  "objectStoreSync.waiting.localUnavailable": "本机原件或目录暂时不可用。",
  "objectStoreSync.waiting.remoteBusy": "远端正在处理其他任务，稍后会自动继续。",
  "objectStoreSync.conflict.none": "当前没有冲突。",
  "objectStoreSync.conflict.conflict": "存在待处理的同步冲突。",
  "objectStoreSync.conflict.maintenance": "存储空间处于维护中，写入已暂停。",
  "objectStoreSync.conflict.authorizationRequired": "需要重新授权后才能继续。",
  "objectStoreSync.conflict.permissionLost": "权限丢失，操作已停止。",
  "objectStoreSync.merge.completed": "合并预览已确认，已按选择处理。",
  "objectStoreSync.merge.stale": "预览已失效，请重新计算后再确认。",
  "objectStoreSync.scope.confirmed": "首发范围已确认。",
  "objectStoreSync.scope.stale": "首发范围已变化，请重新检查。",
  "objectStoreSync.identity.resolved": "映射决定已提交。",
  "objectStoreSync.playlist.renamed": "本地歌单已重命名，未覆盖或合并远端歌单。",
  "objectStoreSync.deletion.resolved": "删除范围决定已提交。",
  "objectStoreSync.deletion.changed": "删除影响范围已变化，请重新确认。",
  "objectStoreSync.prior.accepted": "已接受当前结果，旧待办不会自动重放。",
  "objectStoreSync.prior.submitted": "已提交新的编辑，不会自动重放旧批次。",
  "objectStoreSync.repair.completed": "定向修复已完成。",
  "objectStoreSync.repair.permissionLost": "修复权限已丢失，未删除任何内容。",
  "objectStoreSync.repair.unavailable": "修复目标暂时不可用，请稍后重试。",
  "objectStoreSync.inventory.cleaned": "空间清理已完成。",
  "objectStoreSync.cancelled": "操作已取消，未应用更改。",
};

export function messageText(key: string): string | undefined {
  return MESSAGES[key];
}

function errorKey(cause: unknown): string | null {
  if (typeof cause === "string") return cause;
  if (typeof cause !== "object" || cause === null) return null;
  if ("messageKey" in cause && typeof cause.messageKey === "string") return cause.messageKey;
  if ("message_key" in cause && typeof cause.message_key === "string") return cause.message_key;
  return null;
}

function errorField(cause: unknown): string | null {
  if (typeof cause !== "object" || cause === null) return null;
  if ("field" in cause && typeof cause.field === "string" && cause.field.length > 0) {
    return cause.field;
  }
  return null;
}

/** User-facing error text derived only from classified keys/fields, never raw messages. */
export function objectStoreSyncErrorText(cause: unknown): string {
  const key = errorKey(cause);
  if (key !== null) {
    const mapped = messageText(key);
    if (mapped !== undefined) return mapped;
    if (key.startsWith("objectStoreSync.")) return "对象存储同步操作未完成，请稍后重试。";
  }
  const field = errorField(cause);
  if (field !== null) return `输入无效（${field}），请检查后重试。`;
  return "对象存储同步操作失败，未确认任何更改。";
}

export function actionOutcomeText(outcome: ObjectStoreActionOutcomeDto): string {
  const mapped = messageText(outcome.messageKey);
  if (mapped !== undefined) return mapped;
  switch (outcome.kind) {
    case "completed":
      return "操作已完成。";
    case "pending":
      return "已排队等待处理。";
    case "stale":
      return "内容已变化，请重新检查后再确认。";
    case "conflict":
      return "远端内容已变化，请重新核对后再确认。";
    case "permission_lost":
      return "权限已丢失，操作已停止；没有删除任何内容。";
    case "disk_full":
      return "磁盘空间不足，已保留本地内容。";
    case "offline":
      return "当前离线，已保存的内容会在恢复连接后继续同步。";
    case "unsupported":
      return "当前版本尚未绑定该操作（unsupported），没有执行任何更改。";
    case "invalid":
      return "输入无效，请检查后重试。";
    case "cancelled":
      return "已取消，未应用更改。";
    case "waiting":
      return "正在等待上传或冲突处理，稍后会自动继续。";
    case "authorization_required":
      return "需要重新授权或更新凭据。";
  }
}

export function phaseText(phase: ObjectStorePhaseDto): string {
  switch (phase) {
    case "unconfigured":
      return "未配置";
    case "disabled":
      return "已停用";
    case "paused":
      return "已暂停";
    case "unbound":
      return "已解绑";
    case "idle":
      return "空闲";
    case "running":
      return "传输中";
    case "pending":
      return "待处理";
    case "conflict":
      return "需要处理";
    case "authorization_required":
      return "需要授权";
    case "error":
      return "出错";
    case "shutting_down":
      return "正在退出";
  }
}

export function syncStateText(state: ObjectStoreSyncState): string {
  switch (state) {
    case "unconfigured":
      return "未配置";
    case "disabled":
      return "已停用";
    case "paused":
      return "已暂停";
    case "unbound":
      return "已解绑";
    case "idle":
      return "空闲";
    case "saved":
      return "本地已保存 · 等待同步";
    case "transferring":
      return "传输中";
    case "pending":
      return "待处理";
    case "waiting":
      return "等待上传";
    case "conflict":
      return "需要处理冲突";
    case "authorization_required":
      return "需要重新授权";
    case "complete":
      return "已完整同步";
    case "offline":
      return "离线";
    case "error":
      return "同步失败";
  }
}

export function waitReasonText(reason: ObjectStoreWaitReasonDto | null): string {
  switch (reason) {
    case "network_offline":
      return "网络离线";
    case "remote_busy":
      return "远端忙碌";
    case "upload_claim_waiting":
      return "等待上传资格";
    case "permission_lost":
      return "权限丢失";
    case "disk_full":
      return "磁盘空间不足";
    case "conflict":
      return "存在冲突";
    case "maintenance":
      return "空间维护中";
    case "authorization_required":
      return "需要授权";
    case "local_unavailable":
      return "本机原件不可用";
    case null:
      return "无";
  }
}

export function conflictKindText(kind: ObjectStoreConflictKindDto | null): string {
  switch (kind) {
    case "conflict":
      return "远端或本地冲突";
    case "maintenance":
      return "空间维护中";
    case "authorization_required":
      return "需要授权";
    case "permission_lost":
      return "权限丢失";
    case null:
      return "无";
  }
}

export function failureKindText(kind: ObjectStoreFailureKindDto): string {
  switch (kind) {
    case "network":
      return "网络不可用";
    case "permission_denied":
      return "权限被拒绝";
    case "conflict":
      return "内容冲突";
    case "incompatible":
      return "协议不兼容";
    case "authorization_required":
      return "需要授权";
    case "invalid":
      return "配置无效";
    case "vault":
      return "安全存储不可用";
    case "local":
      return "本机任务失败";
    case "cancelled":
      return "已取消";
    case "protocol":
      return "协议错误";
    case "repair":
      return "修复未完成";
    case "unsupported":
      return "当前版本不支持";
  }
}

export function mappingStatusText(status: ObjectStoreMappingStatusDto): string {
  switch (status) {
    case "unique":
      return "唯一匹配";
    case "ambiguous":
      return "存在多个候选";
    case "untrusted":
      return "来源不可信";
    case "awaiting_completion":
      return "等待首发完成";
    case "missing_evidence":
      return "缺少原件证据";
    case "review":
      return "需要人工核对";
  }
}

export function recoveryModeText(mode: ObjectStoreRecoveryModeDto): string {
  switch (mode) {
    case "original_owner":
      return "原设备持有发布权";
    case "other_device":
      return "其他设备不能接管首发";
    case "not_initializing":
      return "当前不在首发阶段";
    case "unavailable":
      return "原端恢复信息不可用";
  }
}

export function repairReasonText(reason: ObjectStoreRepairReasonDto): string {
  switch (reason) {
    case "missing":
      return "对象缺失";
    case "corrupt":
      return "对象内容损坏";
  }
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "0 B";
  if (bytes < 1000) return `${Math.trunc(bytes)} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1000;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit += 1;
  }
  return `${value.toFixed(value >= 10 ? 1 : 2)} ${units[unit]}`;
}

export function formatTimestamp(epochSeconds: number | null): string {
  if (epochSeconds === null) return "未知时间";
  const date = new Date(epochSeconds * 1000);
  if (Number.isNaN(date.getTime())) return "未知时间";
  return date.toLocaleString();
}
