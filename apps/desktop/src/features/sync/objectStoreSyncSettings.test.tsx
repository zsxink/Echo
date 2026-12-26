import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type {
  ObjectStoreInitialScopeConfirmDto,
  ObjectStoreInitialScopeDto,
  ObjectStoreSyncStatusDto,
} from "../../ipc/ipc-types.generated";
import { ObjectStoreSyncSettings } from "./ObjectStoreSyncSettings";
import {
  completedOutcome,
  makeAdapter,
  makeConfirm,
  makePreview,
  makeScope,
  makeStatus,
  sampleDigest,
  unconfiguredStatus,
} from "./objectStoreSyncTestFixtures";

function deferred<T>() {
  let resolve: (value: T) => void = () => undefined;
  const promise = new Promise<T>((settle) => {
    resolve = settle;
  });
  return { promise, resolve };
}

function originalOwnerScope(
  overrides: Partial<ObjectStoreInitialScopeDto> = {},
): ObjectStoreInitialScopeDto {
  return makeScope({
    originalRecovery: {
      originalDeviceAvailable: true,
      canTakeOver: true,
      mode: "original_owner",
      titleKey: "objectStoreSync.recovery.owner",
      explanationKey: "objectStoreSync.recovery.ownerExplain",
      recoveryHintKey: null,
    },
    ...overrides,
  });
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("ObjectStoreSyncSettings status and lifecycle", () => {
  it("shows loading, accepts pushed status, and releases its subscription on unmount", async () => {
    const pendingStatus = deferred<ObjectStoreSyncStatusDto>();
    const unsubscribe = vi.fn();
    let pushStatus: ((status: ObjectStoreSyncStatusDto) => void) | undefined;
    const adapter = makeAdapter({
      status: () => pendingStatus.promise,
      subscribeStatus: (handler) => {
        pushStatus = handler;
        return unsubscribe;
      },
    });

    const view = render(<ObjectStoreSyncSettings adapter={adapter} />);
    expect(screen.getByTestId("object-store-loading")).toHaveTextContent(
      "正在读取对象存储同步状态",
    );

    await act(async () => {
      pendingStatus.resolve(makeStatus());
      await pendingStatus.promise;
    });
    expect(screen.getByTestId("object-store-state")).toHaveTextContent("已完整同步");

    act(() => {
      pushStatus?.(
        makeStatus({
          phase: "pending",
          syncState: "waiting",
          waiting: {
            waitingUploads: 3,
            eligible: true,
            reason: "upload_claim_waiting",
            timeoutTakeoverAvailable: true,
            canRetry: true,
            messageKey: "objectStoreSync.waiting.uploadClaim",
          },
        }),
      );
    });
    expect(screen.getByTestId("object-store-waiting")).toHaveTextContent("等待上传：3 项");
    expect(screen.getByTestId("object-store-state")).toHaveTextContent("等待上传");

    view.unmount();
    expect(unsubscribe).toHaveBeenCalledTimes(1);
  });

  it("separates saved, transferring, pending, and offline-playable complete buckets", async () => {
    const adapter = makeAdapter({
      status: async () =>
        makeStatus({
          saved: { plays: 2, operations: 3 },
          transferring: {
            active: true,
            roundId: 7,
            pendingOperations: 2,
            pendingCandidates: 1,
            pendingIncoming: 3,
          },
          pending: {
            operations: 4,
            candidates: 5,
            incoming: 6,
            frozenBatch: true,
            confirmedBatch: 8,
            waitingUploads: 2,
            conflicts: 1,
          },
          complete: { version: 9, observedVersion: 9, offlineComplete: true },
        }),
    });

    render(<ObjectStoreSyncSettings adapter={adapter} />);

    expect(await screen.findByTestId("object-store-saved")).toHaveTextContent(
      "2 次播放 · 3 项更改",
    );
    expect(screen.getByTestId("object-store-transferring")).toHaveTextContent("第 7 轮传输中");
    expect(screen.getByTestId("object-store-transferring")).toHaveTextContent(
      "待处理操作 2 · 候选 1 · 入站 3",
    );
    expect(screen.getByTestId("object-store-pending")).toHaveTextContent("15 项");
    expect(screen.getByTestId("object-store-pending")).toHaveTextContent("已冻结批次");
    expect(screen.getByTestId("object-store-pending")).toHaveTextContent("最近确认批次 8");
    expect(screen.getByTestId("object-store-complete")).toHaveTextContent(
      "已完整同步（可离线播放）",
    );
    expect(screen.getByTestId("object-store-complete")).toHaveTextContent("断开存储也可离线播放");
  });

  it("runs lifecycle actions, confirms unbind, and ignores an older action response after a pushed event", async () => {
    const pause = vi.fn(async () =>
      makeStatus({ paused: true, phase: "paused", syncState: "paused" }),
    );
    const resume = vi.fn(async () => makeStatus({ activeRound: 7 }));
    const cancel = vi.fn(async () => makeStatus());
    const syncNow = vi.fn(async () => makeStatus());
    const retry = vi.fn(async () => makeStatus());
    const disable = vi.fn(async () =>
      makeStatus({ enabled: false, phase: "disabled", syncState: "disabled" }),
    );
    const enable = vi.fn(async () => makeStatus());
    const unbind = vi.fn(async () =>
      makeStatus({ configured: true, enabled: false, phase: "unbound", syncState: "unbound" }),
    );
    let pushStatus: ((status: ObjectStoreSyncStatusDto) => void) | undefined;
    const adapter = makeAdapter({
      subscribeStatus: (handler) => {
        pushStatus = handler;
        return () => undefined;
      },
      pause,
      resume,
      cancel,
      syncNow,
      retry,
      disable,
      enable,
      unbind,
    });

    const firstView = render(<ObjectStoreSyncSettings adapter={adapter} />);
    expect(await screen.findByTestId("object-store-state")).toHaveTextContent("已完整同步");

    fireEvent.click(screen.getByTestId("object-store-pause"));
    await waitFor(() => expect(pause).toHaveBeenCalledTimes(1));
    expect(await screen.findByTestId("object-store-paused")).toBeInTheDocument();
    expect(screen.getByTestId("object-store-notice")).toHaveTextContent("对象存储同步已暂停");

    fireEvent.click(screen.getByTestId("object-store-resume"));
    await waitFor(() => expect(resume).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(screen.queryByTestId("object-store-paused")).not.toBeInTheDocument(),
    );

    fireEvent.click(screen.getByTestId("object-store-cancel"));
    await waitFor(() => expect(cancel).toHaveBeenCalledTimes(1));
    expect(await screen.findByTestId("object-store-notice")).toHaveTextContent(
      "已请求取消当前同步轮次",
    );

    fireEvent.click(screen.getByTestId("object-store-sync-now"));
    await waitFor(() => expect(syncNow).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByTestId("object-store-retry"));
    await waitFor(() => expect(retry).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByTestId("object-store-disable"));
    await waitFor(() => expect(disable).toHaveBeenCalledTimes(1));
    expect(await screen.findByTestId("object-store-disabled")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("object-store-enable"));
    await waitFor(() => expect(enable).toHaveBeenCalledTimes(1));

    const confirm = vi
      .spyOn(window, "confirm")
      .mockReturnValueOnce(false)
      .mockReturnValueOnce(true);
    fireEvent.click(screen.getByTestId("object-store-unbind"));
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(unbind).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("object-store-unbind"));
    await waitFor(() => expect(unbind).toHaveBeenCalledTimes(1));
    expect(confirm).toHaveBeenCalledTimes(2);
    expect(await screen.findByTestId("object-store-unbound")).toBeInTheDocument();
    expect(screen.queryByTestId("object-store-config-form")).not.toBeInTheDocument();
    expect(screen.queryByTestId("object-store-empty")).not.toBeInTheDocument();
    expect(screen.getByTestId("object-store-edit-config")).toBeInTheDocument();
    firstView.unmount();

    // A pushed event is newer than an in-flight action response: the stale
    // response must not overwrite the event's status.
    const staleAction = deferred<ObjectStoreSyncStatusDto>();
    const enableAgain = vi.fn(() => staleAction.promise);
    const staleAdapter = makeAdapter({
      status: async () => makeStatus({ enabled: false, phase: "disabled", syncState: "disabled" }),
      subscribeStatus: (handler) => {
        pushStatus = handler;
        return () => undefined;
      },
      enable: enableAgain,
    });
    const staleView = render(<ObjectStoreSyncSettings adapter={staleAdapter} />);
    expect(await screen.findByTestId("object-store-disabled")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("object-store-enable"));
    await waitFor(() => expect(enableAgain).toHaveBeenCalledTimes(1));
    act(() => {
      pushStatus?.(
        makeStatus({
          phase: "pending",
          syncState: "waiting",
          waiting: {
            waitingUploads: 1,
            eligible: false,
            reason: "upload_claim_waiting",
            timeoutTakeoverAvailable: false,
            canRetry: true,
            messageKey: "objectStoreSync.waiting.uploadClaim",
          },
        }),
      );
    });
    expect(screen.getByTestId("object-store-state")).toHaveTextContent("等待上传");
    await act(async () => {
      staleAction.resolve(makeStatus({ enabled: true, phase: "idle", syncState: "complete" }));
      await staleAction.promise;
    });
    expect(screen.getByTestId("object-store-state")).toHaveTextContent("等待上传");
    staleView.unmount();
  });

  it("shows waiting eligibility, timeout takeover, conflicts, authorization, offline, and permission loss", async () => {
    const waitingStatus = makeStatus({
      phase: "pending",
      syncState: "waiting",
      waiting: {
        waitingUploads: 2,
        eligible: true,
        reason: "upload_claim_waiting",
        timeoutTakeoverAvailable: true,
        canRetry: true,
        messageKey: "objectStoreSync.waiting.uploadClaim",
      },
    });
    const conflictStatus = makeStatus({
      phase: "conflict",
      syncState: "conflict",
      waiting: {
        waitingUploads: 1,
        eligible: false,
        reason: "permission_lost",
        timeoutTakeoverAvailable: false,
        canRetry: true,
        messageKey: "objectStoreSync.waiting.permissionLost",
      },
      conflict: {
        active: true,
        kind: "conflict",
        canRetry: true,
        messageKey: "objectStoreSync.conflict.conflict",
      },
    });
    let currentStatus = waitingStatus;
    const syncNow = vi.fn(async () => currentStatus);
    const retry = vi.fn(async () => currentStatus);
    let pushStatus: ((status: ObjectStoreSyncStatusDto) => void) | undefined;
    const adapter = makeAdapter({
      status: async () => waitingStatus,
      subscribeStatus: (handler) => {
        pushStatus = handler;
        return () => undefined;
      },
      syncNow,
      retry,
    });
    const push = (next: ObjectStoreSyncStatusDto) => {
      currentStatus = next;
      act(() => {
        pushStatus?.(next);
      });
    };

    render(<ObjectStoreSyncSettings adapter={adapter} />);
    const waiting = await screen.findByTestId("object-store-waiting");
    expect(waiting).toHaveTextContent("等待上传：2 项");
    expect(waiting).toHaveTextContent("当前可以开始或重试上传");
    expect(waiting).toHaveTextContent("可接管超时上传");
    fireEvent.click(screen.getByTestId("object-store-waiting-takeover"));
    await waitFor(() => expect(syncNow).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByTestId("object-store-waiting-retry"));
    await waitFor(() => expect(retry).toHaveBeenCalledTimes(1));

    push(conflictStatus);
    expect(screen.getByTestId("object-store-waiting")).toHaveTextContent("权限丢失");
    expect(screen.getByTestId("object-store-waiting")).toHaveTextContent("上传权限已丢失");
    expect(screen.getByTestId("object-store-conflict")).toHaveTextContent("远端或本地冲突");
    expect(screen.getByTestId("object-store-conflict")).toHaveTextContent("存在待处理的同步冲突");
    fireEvent.click(screen.getByTestId("object-store-conflict-retry"));
    await waitFor(() => expect(retry).toHaveBeenCalledTimes(2));
    fireEvent.click(screen.getByTestId("object-store-conflict-now"));
    await waitFor(() => expect(syncNow).toHaveBeenCalledTimes(2));
    fireEvent.click(screen.getByTestId("object-store-conflict-credentials"));
    expect(screen.getByTestId("object-store-config-form")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("object-store-config-cancel"));

    push(
      makeStatus({
        phase: "authorization_required",
        syncState: "authorization_required",
        credentialRequired: true,
        conflict: {
          active: true,
          kind: "authorization_required",
          canRetry: false,
          messageKey: "objectStoreSync.conflict.authorizationRequired",
        },
      }),
    );
    expect(screen.getByTestId("object-store-conflict")).toHaveTextContent("需要授权");
    expect(screen.getByTestId("object-store-conflict")).toHaveTextContent("需要重新授权后才能继续");
    expect(screen.getByTestId("object-store-conflict-retry")).toBeInTheDocument();

    push(
      makeStatus({
        phase: "pending",
        syncState: "waiting",
        waiting: {
          waitingUploads: 2,
          eligible: false,
          reason: "disk_full",
          timeoutTakeoverAvailable: false,
          canRetry: true,
          messageKey: "objectStoreSync.waiting.diskFull",
        },
      }),
    );
    expect(screen.getByTestId("object-store-waiting")).toHaveTextContent("磁盘空间不足");
    expect(screen.getByTestId("object-store-waiting")).toHaveTextContent(
      "磁盘空间不足，等待释放空间后继续",
    );

    push(
      makeStatus({
        phase: "error",
        syncState: "offline",
        lastFailure: { kind: "network", messageKey: "objectStoreSync.failure.network" },
      }),
    );
    expect(screen.getByTestId("object-store-offline")).toHaveTextContent("当前离线");
    expect(screen.getByTestId("object-store-last-failure")).toHaveTextContent("网络不可用");

    push(
      makeStatus({
        phase: "error",
        syncState: "error",
        lastFailure: { kind: "vault", messageKey: "objectStoreSync.failure.vault" },
      }),
    );
    expect(screen.getByTestId("object-store-unavailable")).toHaveTextContent("安全存储不可用");
    expect(screen.getByTestId("object-store-last-failure")).toHaveTextContent("安全存储不可用");

    push(
      makeStatus({
        phase: "error",
        syncState: "error",
        lastFailure: {
          kind: "permission_denied",
          messageKey: "objectStoreSync.failure.permissionDenied",
        },
      }),
    );
    expect(screen.getByTestId("object-store-last-failure")).toHaveTextContent("权限被拒绝");
  });

  it("shows a load error without raw details and retries on demand", async () => {
    const status = vi
      .fn<() => Promise<ObjectStoreSyncStatusDto>>()
      .mockRejectedValueOnce(
        Object.assign(new Error("raw-secret-path-/tmp/private"), {
          messageKey: "objectStoreSync.offline",
          code: "network",
          retryable: true,
        }),
      )
      .mockResolvedValueOnce(makeStatus());
    let pushError: ((error: unknown) => void) | undefined;
    const subscriptionAdapter = makeAdapter({
      status,
      subscribeStatus: (_handler, onError) => {
        pushError = onError;
        return () => undefined;
      },
    });

    render(<ObjectStoreSyncSettings adapter={subscriptionAdapter} />);
    const alert = await screen.findByTestId("object-store-error");
    expect(alert).toHaveTextContent("当前离线，已保存的内容会在恢复连接后继续同步");
    expect(document.body.textContent).not.toContain("raw-secret-path");
    expect(document.body.textContent).not.toContain("/tmp/private");

    fireEvent.click(screen.getByTestId("object-store-retry-load"));
    expect(await screen.findByTestId("object-store-status")).toBeInTheDocument();
    expect(status).toHaveBeenCalledTimes(2);

    act(() => {
      pushError?.(
        Object.assign(new Error("raw-subscription-detail"), {
          messageKey: "error.unavailable",
          code: "unavailable",
          retryable: true,
        }),
      );
    });
    expect(await screen.findByTestId("object-store-error")).toHaveTextContent(
      "服务暂时不可用，请稍后重试",
    );
    expect(document.body.textContent).not.toContain("raw-subscription-detail");
  });

  it("reports unbound capabilities without blocking status and surfaces explicit unsupported errors", async () => {
    const preview = vi.fn(async () => {
      throw Object.assign(new Error("raw-unsupported-detail"), {
        code: "unsupported",
        messageKey: "objectStoreSync.unsupported",
        retryable: false,
      });
    });
    const adapter = makeAdapter({
      status: async () =>
        makeStatus({
          capabilities: {
            transport: false,
            preview: false,
            initialScope: false,
            identity: false,
            playlistConflicts: false,
            deletionReviews: false,
            priorWriters: false,
            repair: false,
            inventory: false,
            cleanup: false,
            unsupportedReason: "objectStoreSync.unsupported.coreBindingUnavailable",
          },
        }),
      preview,
    });

    render(<ObjectStoreSyncSettings adapter={adapter} />);
    const capabilities = await screen.findByTestId("object-store-capabilities");
    expect(capabilities).toHaveTextContent("unsupported");
    expect(capabilities).toHaveTextContent("合并预览");
    expect(capabilities).toHaveTextContent("定向修复");
    expect(capabilities).toHaveTextContent("当前版本尚未装配对象存储传输与维护会话");
    expect(capabilities).not.toHaveTextContent("raw-unsupported-detail");

    fireEvent.click(screen.getByTestId("object-store-preview-load"));
    expect(await screen.findByTestId("object-store-preview-error")).toHaveTextContent(
      "当前版本尚未绑定对象存储同步的这项能力（unsupported）",
    );
    expect(document.body.textContent).not.toContain("raw-unsupported-detail");
  });
});

describe("ObjectStoreSyncSettings configuration", () => {
  it("validates HTTPS and maintenance credentials, clears secrets immediately, and never echoes them", async () => {
    const pendingConfigure = deferred<ObjectStoreSyncStatusDto>();
    const configure = vi.fn(() => pendingConfigure.promise);
    const adapter = makeAdapter({
      status: async () => unconfiguredStatus(),
      configure,
    });

    render(<ObjectStoreSyncSettings adapter={adapter} />);
    expect(await screen.findByTestId("object-store-empty")).toHaveTextContent(
      "尚未配置对象存储同步",
    );
    const origin = screen.getByLabelText("Origin");
    const region = screen.getByLabelText("Region");
    const bucket = screen.getByLabelText("Bucket");
    const prefix = screen.getByLabelText("Prefix");
    const syncAccess = screen.getByLabelText("同步访问密钥 ID");
    const syncSecret = screen.getByLabelText("同步密钥");
    const maintenanceAccess = screen.getByLabelText("维护访问密钥 ID（可选）");
    const maintenanceSecret = screen.getByLabelText("维护密钥（可选）");

    fireEvent.change(origin, { target: { value: "http://insecure.example.com" } });
    fireEvent.change(region, { target: { value: "us-east-1" } });
    fireEvent.change(bucket, { target: { value: "echo" } });
    fireEvent.change(prefix, { target: { value: "library" } });
    fireEvent.change(syncAccess, { target: { value: "sync-access" } });
    fireEvent.change(syncSecret, { target: { value: "sync-super-secret-1" } });
    fireEvent.click(screen.getByTestId("object-store-config-submit"));
    expect(await screen.findByTestId("object-store-config-error")).toHaveTextContent(
      "Origin 必须使用不含凭据、查询或片段的 https:// 地址",
    );
    expect(configure).not.toHaveBeenCalled();
    expect(syncSecret).toHaveValue("");
    expect(document.body.textContent).not.toContain("sync-super-secret-1");

    fireEvent.change(origin, { target: { value: "https://s3.example.com" } });
    fireEvent.change(syncAccess, { target: { value: "sync-access" } });
    fireEvent.change(syncSecret, { target: { value: "sync-super-secret-2" } });
    fireEvent.change(maintenanceAccess, { target: { value: "maint-access" } });
    fireEvent.click(screen.getByTestId("object-store-config-submit"));
    expect(await screen.findByTestId("object-store-config-error")).toHaveTextContent(
      "维护凭据必须同时填写访问密钥 ID 和密钥",
    );
    expect(configure).not.toHaveBeenCalled();
    expect(syncSecret).toHaveValue("");
    expect(document.body.textContent).not.toContain("sync-super-secret-2");

    fireEvent.change(syncAccess, { target: { value: "sync-access" } });
    fireEvent.change(syncSecret, { target: { value: "sync-super-secret-3" } });
    fireEvent.change(maintenanceAccess, { target: { value: "sync-access" } });
    fireEvent.change(maintenanceSecret, { target: { value: "maint-super-secret-3" } });
    fireEvent.click(screen.getByTestId("object-store-config-submit"));
    expect(await screen.findByTestId("object-store-config-error")).toHaveTextContent(
      "维护凭据必须与同步凭据不同",
    );
    expect(configure).not.toHaveBeenCalled();
    expect(document.body.textContent).not.toContain("sync-super-secret-3");
    expect(document.body.textContent).not.toContain("maint-super-secret-3");

    fireEvent.change(syncAccess, { target: { value: "sync-access" } });
    fireEvent.change(syncSecret, { target: { value: "sync-super-secret-4" } });
    fireEvent.change(maintenanceAccess, { target: { value: "maint-access" } });
    fireEvent.change(maintenanceSecret, { target: { value: "maint-super-secret-4" } });
    fireEvent.click(screen.getByTestId("object-store-config-submit"));
    await waitFor(() => expect(configure).toHaveBeenCalledTimes(1));
    expect(configure).toHaveBeenCalledWith({
      origin: "https://s3.example.com",
      region: "us-east-1",
      bucket: "echo",
      prefix: "library",
      addressing: "path",
      syncAccessKeyId: "sync-access",
      syncSecretAccessKey: "sync-super-secret-4",
      maintenanceAccessKeyId: "maint-access",
      maintenanceSecretAccessKey: "maint-super-secret-4",
      enable: true,
    });
    expect(syncSecret).toHaveValue("");
    expect(maintenanceSecret).toHaveValue("");
    expect(document.body.textContent).not.toContain("sync-super-secret-4");
    expect(document.body.textContent).not.toContain("maint-super-secret-4");

    await act(async () => {
      pendingConfigure.resolve(makeStatus());
      await pendingConfigure.promise;
    });
    expect(await screen.findByTestId("object-store-notice")).toHaveTextContent(
      "凭据仅写入本机安全存储，不会回显",
    );
    expect(screen.getByTestId("object-store-credentials")).toHaveTextContent(
      "同步凭据：已保存在本机安全存储",
    );
    expect(screen.getByTestId("object-store-credentials")).toHaveTextContent(
      "维护凭据：已保存在本机安全存储",
    );
    expect(screen.getByTestId("object-store-config-summary")).toHaveTextContent(
      "https://s3.example.com · echo/library · us-east-1 · 路径寻址",
    );
    expect(document.body.textContent).not.toContain("sync-super-secret-4");
    expect(document.body.textContent).not.toContain("maint-super-secret-4");
    expect(document.body.textContent).not.toContain("sync-access");
    expect(document.body.textContent).not.toContain("maint-access");
  });

  it("maps configuration failures to classified text and never echoes raw errors or credentials", async () => {
    const configure = vi.fn(async () => {
      throw Object.assign(new Error("raw-secret-in-error-sync-secret-9"), {
        code: "storage",
        messageKey: "objectStoreSync.diskFull",
        retryable: false,
      });
    });
    const adapter = makeAdapter({
      status: async () => unconfiguredStatus(),
      configure,
    });

    render(<ObjectStoreSyncSettings adapter={adapter} />);
    await screen.findByTestId("object-store-empty");
    fireEvent.change(screen.getByLabelText("Origin"), {
      target: { value: "https://s3.example.com" },
    });
    fireEvent.change(screen.getByLabelText("Region"), { target: { value: "us-east-1" } });
    fireEvent.change(screen.getByLabelText("Bucket"), { target: { value: "echo" } });
    fireEvent.change(screen.getByLabelText("Prefix"), { target: { value: "library" } });
    fireEvent.change(screen.getByLabelText("同步访问密钥 ID"), {
      target: { value: "sync-access" },
    });
    fireEvent.change(screen.getByLabelText("同步密钥"), { target: { value: "sync-secret-9" } });
    fireEvent.click(screen.getByTestId("object-store-config-submit"));

    expect(await screen.findByTestId("object-store-config-error")).toHaveTextContent(
      "磁盘空间不足，已保留本地内容",
    );
    expect(screen.getByLabelText("同步密钥")).toHaveValue("");
    expect(document.body.textContent).not.toContain("raw-secret-in-error-sync-secret-9");
    expect(document.body.textContent).not.toContain("sync-secret-9");
    expect(configure).toHaveBeenCalledTimes(1);
  });

  it("prefills only non-secret endpoint fields when editing configuration", async () => {
    const configure = vi.fn(async () => makeStatus());
    const adapter = makeAdapter({ configure });
    render(<ObjectStoreSyncSettings adapter={adapter} />);
    await screen.findByTestId("object-store-status");

    fireEvent.click(screen.getByTestId("object-store-edit-config"));
    expect(screen.getByLabelText("Origin")).toHaveValue("https://s3.example.com");
    expect(screen.getByLabelText("Region")).toHaveValue("us-east-1");
    expect(screen.getByLabelText("Bucket")).toHaveValue("echo");
    expect(screen.getByLabelText("Prefix")).toHaveValue("library");
    expect(screen.getByLabelText("同步访问密钥 ID")).toHaveValue("");
    expect(screen.getByLabelText("同步密钥")).toHaveValue("");
    expect(screen.getByLabelText("维护访问密钥 ID（可选）")).toHaveValue("");
    expect(screen.getByLabelText("维护密钥（可选）")).toHaveValue("");
    expect(document.body.textContent).not.toContain("secret");

    fireEvent.click(screen.getByTestId("object-store-config-cancel"));
    expect(screen.queryByTestId("object-store-config-form")).not.toBeInTheDocument();
    expect(configure).not.toHaveBeenCalled();
  });
});

describe("ObjectStoreSyncSettings merge preview", () => {
  it("renders counts, space gap, conflicts, mapping candidates, and path collisions, and blocks confirm", async () => {
    const preview = vi.fn(async () =>
      makePreview({
        pendingReview: 1,
        conflicts: [
          {
            kind: "same_digest",
            messageKey: "objectStoreSync.conflict.conflict",
            blocking: true,
            digest: sampleDigest,
            path: "Music/song.flac",
            localIds: ["song-1"],
            sharedIds: ["shared-1"],
            detail: "同摘要多候选",
          },
        ],
        space: {
          availableBytes: 1_000_000,
          requiredBytes: 2_501_300,
          gapBytes: 1_501_300,
          fits: false,
        },
        mappingCandidates: [
          {
            localSongId: "song-1",
            title: "本机歌曲",
            digest: sampleDigest,
            status: "ambiguous",
            candidates: [
              {
                sharedSongId: "shared-1",
                title: "远端一",
                digest: sampleDigest,
                existsLocally: false,
              },
            ],
          },
        ],
        pathCollisions: [
          {
            path: "Music/song.flac",
            localSongId: "song-1",
            remoteSongId: "remote-1",
            resolution: "rename_local",
            suggestedPath: "Music/song (1).flac",
          },
        ],
      }),
    );
    const adapter = makeAdapter({ preview });
    render(<ObjectStoreSyncSettings adapter={adapter} />);
    await screen.findByTestId("object-store-status");

    fireEvent.change(screen.getByLabelText("本机来源"), { target: { value: "unverified_backup" } });
    fireEvent.change(screen.getByLabelText("可用空间（字节，可选）"), {
      target: { value: "1000000" },
    });
    fireEvent.click(screen.getByTestId("object-store-preview-load"));
    await waitFor(() =>
      expect(preview).toHaveBeenCalledWith({
        provenance: "unverified_backup",
        availableBytes: 1_000_000,
      }),
    );

    const panel = await screen.findByTestId("object-store-preview");
    expect(panel).toHaveTextContent("2 项 · 1.00 KB");
    expect(panel).toHaveTextContent("3 项 · 2.50 MB");
    expect(panel).toHaveTextContent("1 项 · 300 B");
    expect(panel).toHaveTextContent(/待核对\s*1 项/);
    expect(panel).toHaveTextContent("远端版本 4 · 代次 2 · 首发已完成");
    expect(panel).toHaveTextContent("可用 1.00 MB");
    expect(panel).toHaveTextContent("需要 2.50 MB");
    expect(panel).toHaveTextContent("缺口 1.50 MB");
    expect(panel).toHaveTextContent("空间不足，不能确认");
    expect(panel).toHaveTextContent("仍有 1 项待核对");
    expect(panel).toHaveTextContent("阻塞 · same_digest");
    expect(panel).toHaveTextContent(sampleDigest);
    expect(panel).toHaveTextContent("映射候选");
    expect(panel).toHaveTextContent("存在多个候选");
    expect(panel).toHaveTextContent("路径冲突");
    expect(panel).toHaveTextContent("本机改名");
    expect(panel).toHaveTextContent("建议路径 Music/song (1).flac");
    expect(screen.getByTestId("object-store-preview-confirm")).toBeDisabled();

    // Invalid byte input is rejected before calling the backend.
    fireEvent.change(screen.getByLabelText("可用空间（字节，可选）"), {
      target: { value: "not-a-number" },
    });
    fireEvent.click(screen.getByTestId("object-store-preview-load"));
    expect(await screen.findByTestId("object-store-preview-error")).toHaveTextContent(
      "可用空间必须是非负整数",
    );
    expect(preview).toHaveBeenCalledTimes(1);
  });

  it("blocks merge confirmation while initial publication awaits the original device", async () => {
    const previewConfirm = vi.fn();
    const preview = vi.fn(async () =>
      makePreview({
        initialComplete: false,
        awaitingInitialCompletion: true,
      }),
    );
    const adapter = makeAdapter({ preview, previewConfirm });
    render(<ObjectStoreSyncSettings adapter={adapter} />);
    await screen.findByTestId("object-store-status");

    fireEvent.click(screen.getByTestId("object-store-preview-load"));
    const panel = await screen.findByTestId("object-store-preview");
    expect(panel).toHaveTextContent("首发尚未完成（等待原端）");
    expect(screen.getByTestId("object-store-preview-initial-incomplete")).toHaveTextContent(
      "其他设备不能接管首发",
    );
    expect(screen.getByTestId("object-store-preview-confirm")).toBeDisabled();
    expect(previewConfirm).not.toHaveBeenCalled();
  });

  it("confirms a clean preview, cancels a preview, and requires recompute after stale feedback", async () => {
    const cleanPreview = makePreview();
    const preview = vi.fn(async () => cleanPreview);
    const previewConfirm = vi
      .fn<(previewId: string) => Promise<ReturnType<typeof makeConfirm>>>()
      .mockResolvedValueOnce(makeConfirm())
      .mockResolvedValueOnce(
        makeConfirm({
          outcome: { kind: "stale", messageKey: "objectStoreSync.merge.stale", retryable: true },
        }),
      );
    const previewCancel = vi.fn(async () => completedOutcome("objectStoreSync.cancelled"));
    const adapter = makeAdapter({ preview, previewConfirm, previewCancel });
    render(<ObjectStoreSyncSettings adapter={adapter} />);
    await screen.findByTestId("object-store-status");

    fireEvent.click(screen.getByTestId("object-store-preview-load"));
    await screen.findByTestId("object-store-preview");
    expect(screen.getByTestId("object-store-preview-confirm")).toBeEnabled();
    fireEvent.click(screen.getByTestId("object-store-preview-confirm"));
    await waitFor(() => expect(previewConfirm).toHaveBeenCalledWith("preview-1"));
    const result = await screen.findByTestId("object-store-preview-result");
    expect(result).toHaveTextContent("合并预览已确认，已按选择处理");
    expect(result).toHaveTextContent("复用 2 项、上传 3 项、下载 1 项、关联 4 项、映射 1 项");
    expect(result).toHaveTextContent("已完整同步");
    expect(result).toHaveTextContent("版本 10");
    expect(screen.queryByTestId("object-store-preview")).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId("object-store-preview-load"));
    await screen.findByTestId("object-store-preview");
    fireEvent.click(screen.getByTestId("object-store-preview-cancel"));
    await waitFor(() => expect(previewCancel).toHaveBeenCalledWith("preview-1"));
    expect(await screen.findByTestId("object-store-preview-notice")).toHaveTextContent("已取消");
    expect(screen.queryByTestId("object-store-preview")).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId("object-store-preview-load"));
    await screen.findByTestId("object-store-preview");
    fireEvent.click(screen.getByTestId("object-store-preview-confirm"));
    expect(await screen.findByTestId("object-store-preview-stale")).toHaveTextContent("预览已失效");
    expect(screen.getByTestId("object-store-preview-confirm")).toBeDisabled();
    fireEvent.click(screen.getByTestId("object-store-preview-load"));
    await waitFor(() => expect(screen.getByTestId("object-store-preview-confirm")).toBeEnabled());
  });

  it("shows a stale preview from the backend and blocks confirm until recomputed", async () => {
    const preview = vi
      .fn<() => Promise<ReturnType<typeof makePreview>>>()
      .mockResolvedValueOnce(makePreview({ stale: true, staleReason: "remote" }))
      .mockResolvedValueOnce(makePreview());
    const adapter = makeAdapter({ preview });
    render(<ObjectStoreSyncSettings adapter={adapter} />);
    await screen.findByTestId("object-store-status");

    fireEvent.click(screen.getByTestId("object-store-preview-load"));
    expect(await screen.findByTestId("object-store-preview-stale")).toHaveTextContent(
      "远端内容已变化",
    );
    expect(screen.getByTestId("object-store-preview-confirm")).toBeDisabled();
    fireEvent.click(screen.getByTestId("object-store-preview-load"));
    await waitFor(() =>
      expect(screen.queryByTestId("object-store-preview-stale")).not.toBeInTheDocument(),
    );
    expect(screen.getByTestId("object-store-preview-confirm")).toBeEnabled();
  });
});

describe("ObjectStoreSyncSettings initial scope and original recovery", () => {
  it("shows scope changes, dependents, unreadable items, and explains why another device cannot take over", async () => {
    const initialScope = vi.fn(async () => makeScope());
    const initialScopeConfirm = vi.fn();
    const adapter = makeAdapter({ initialScope, initialScopeConfirm });
    render(<ObjectStoreSyncSettings adapter={adapter} />);
    await screen.findByTestId("object-store-status");

    fireEvent.click(screen.getByTestId("object-store-initial-load"));
    const scope = await screen.findByTestId("object-store-initial-scope");
    expect(scope).toHaveTextContent("范围版本 3");
    expect(scope).toHaveTextContent("已覆盖至 10");
    expect(scope).toHaveTextContent("已发布 8 首");
    expect(scope).toHaveTextContent("待发布 2 首");
    expect(scope).toHaveTextContent("已确认批次 2");
    expect(scope).toHaveTextContent("不可读 1 项");
    expect(screen.getByTestId("object-store-scope-change")).toHaveTextContent("原件被替换");
    expect(screen.getByTestId("object-store-scope-change")).toHaveTextContent(sampleDigest);
    expect(screen.getByTestId("object-store-scope-change")).toHaveTextContent("已发布");
    expect(scope).toHaveTextContent("受影响依赖");
    expect(scope).toHaveTextContent("歌单 A");
    expect(scope).toHaveTextContent("broken.flac");
    const recovery = screen.getByTestId("object-store-original-recovery");
    expect(recovery).toHaveTextContent("其他设备不能接管首发");
    expect(recovery).toHaveTextContent("其他设备不能接管未完成的首次建库任务");
    expect(recovery).toHaveTextContent("原设备当前不可用");
    expect(screen.queryByRole("button", { name: /接管/ })).not.toBeInTheDocument();
    expect(screen.queryByTestId("object-store-initial-confirm")).not.toBeInTheDocument();
    expect(screen.getByTestId("object-store-initial-not-owner")).toHaveTextContent(
      "仅原设备可确认首发范围变化",
    );
    expect(initialScopeConfirm).not.toHaveBeenCalled();
  });

  it("lets the original owner confirm the scope version and reports completion", async () => {
    const initialScope = vi.fn(async () => originalOwnerScope());
    const initialScopeConfirm = vi.fn(async () => ({
      outcome: completedOutcome("objectStoreSync.scope.confirmed"),
      status: {
        scopeVersion: 4,
        coveredThrough: 11,
        publishedSongs: 10,
        pendingSongs: 0,
        pausedSongs: 1,
        deferredNew: 4,
        pendingDependents: 0,
        complete: true,
        remoteVersion: 8,
        mode: "initial",
        confirmedBatches: 3,
      },
      scopeVersion: 4,
      complete: true,
    }));
    const adapter = makeAdapter({ initialScope, initialScopeConfirm });
    render(<ObjectStoreSyncSettings adapter={adapter} />);
    await screen.findByTestId("object-store-status");

    fireEvent.click(screen.getByTestId("object-store-initial-load"));
    const recovery = await screen.findByTestId("object-store-original-recovery");
    expect(recovery).toHaveTextContent("原设备持有发布权");
    expect(recovery).toHaveTextContent("原设备可以继续完成首发");
    expect(recovery).toHaveTextContent("本机持有匹配的发布者身份，可继续完成已发布批次。");
    expect(recovery).toHaveTextContent("原设备当前可用。");
    expect(screen.queryByTestId("object-store-initial-not-owner")).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId("object-store-initial-confirm"));
    await waitFor(() => expect(initialScopeConfirm).toHaveBeenCalledWith("scope-preview", 3));
    expect(await screen.findByTestId("object-store-initial-notice")).toHaveTextContent(
      "首发范围已确认",
    );
    expect(screen.queryByTestId("object-store-initial-confirm")).not.toBeInTheDocument();
    expect(screen.getByTestId("object-store-initial-scope")).toHaveTextContent("首发已完成");
  });

  it("blocks confirmation when scope is stale and surfaces a stale confirmation outcome", async () => {
    const initialScope = vi
      .fn<() => Promise<ReturnType<typeof makeScope>>>()
      .mockResolvedValueOnce(originalOwnerScope({ stale: true, staleReason: "local" }))
      .mockResolvedValueOnce(originalOwnerScope());
    const initialScopeConfirm = vi.fn(async (): Promise<ObjectStoreInitialScopeConfirmDto> => ({
      outcome: { kind: "stale", messageKey: "objectStoreSync.scope.stale", retryable: true },
      status: makeScope().status,
      scopeVersion: 3,
      complete: false,
    }));
    const adapter = makeAdapter({ initialScope, initialScopeConfirm });
    render(<ObjectStoreSyncSettings adapter={adapter} />);
    await screen.findByTestId("object-store-status");

    fireEvent.click(screen.getByTestId("object-store-initial-load"));
    expect(await screen.findByTestId("object-store-initial-stale")).toHaveTextContent(
      "本地内容已变化",
    );
    expect(screen.getByTestId("object-store-initial-confirm")).toBeDisabled();
    fireEvent.click(screen.getByTestId("object-store-initial-load"));
    await waitFor(() => expect(screen.getByTestId("object-store-initial-confirm")).toBeEnabled());
    fireEvent.click(screen.getByTestId("object-store-initial-confirm"));
    expect(await screen.findByTestId("object-store-initial-notice")).toHaveTextContent(
      "首发范围已变化",
    );
    expect(screen.getByTestId("object-store-initial-stale")).toHaveTextContent("首发范围已变化");
    expect(screen.getByTestId("object-store-initial-stale")).toHaveTextContent(
      "请重新检查后再确认范围版本",
    );
    expect(screen.getByTestId("object-store-initial-confirm")).toBeDisabled();
  });
});
