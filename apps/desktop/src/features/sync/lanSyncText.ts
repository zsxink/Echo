import type { SyncStatus } from "../../ipc/ipc-types.generated";

/**
 * A closed session is not the same as a never-configured one: the persisted
 * intent separates a deliberate stop (pairing kept) from a pause (resumable)
 * and from a library that has no pairing at all.
 */
export function describeStatus(status: SyncStatus | null, loading: boolean): string {
  if (loading) return "正在读取同步服务状态…";
  if (!status) return "无法读取同步服务状态";
  if (status.restoreExhausted) {
    return "自动恢复已停止尝试；可手动重试恢复";
  }
  if (status.lastError) return `同步服务错误：${syncErrorText(status.lastError)}`;
  switch (status.state) {
    case "disabled":
      return status.sessionIntent === "stopped" && status.libraryId
        ? "已停止（配对关系保留）"
        : "已关闭";
    case "restoring":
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

export function syncErrorText(key: string): string {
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
    "sync.rateLimited": "同步主机暂时限制了本机同步请求，请稍后重试。",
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
