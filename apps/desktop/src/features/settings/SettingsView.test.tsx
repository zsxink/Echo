import { SYNC_STATUS_EVENT } from "../../ipc/ipc-types.generated";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SettingsView } from "./SettingsView";

const mocks = (
  globalThis as unknown as {
    __echoTest: {
      setInvoke(command: string, value: unknown): void;
      emit(event: string, payload: unknown): void;
    };
  }
).__echoTest;

beforeEach(() => {
  localStorage.clear();
  mocks.setInvoke("get_close_behavior", "exit");
  mocks.setInvoke("library_status", {
    configured: true,
    readOnly: false,
    unavailable: false,
    scanning: false,
    activeRoot: "root-1",
  });
  mocks.setInvoke("start_scan", {
    generation: 2,
    cancelled: false,
    state: "Completed",
    discovered: 0,
    processed: 0,
    created: 0,
    updated: 0,
    missing: 0,
    skipped: 0,
    failed: 0,
    issues: [],
  });
  mocks.setInvoke("sync_status", syncStatus());
  mocks.setInvoke("sync_storage_space", { libraryRoot: "root-1", availableBytes: null });
  mocks.setInvoke("sync_conflicts", []);
  mocks.setInvoke("object_store_sync_status", {
    configured: false,
    enabled: false,
    paused: false,
    phase: "unconfigured",
    syncState: "unconfigured",
    activeRound: null,
    saved: { plays: 0, operations: 0 },
    transferring: {
      active: false,
      roundId: null,
      pendingOperations: 0,
      pendingCandidates: 0,
      pendingIncoming: 0,
    },
    pending: {
      operations: 0,
      candidates: 0,
      incoming: 0,
      frozenBatch: false,
      confirmedBatch: null,
      waitingUploads: 0,
      conflicts: 0,
    },
    complete: { version: null, observedVersion: null, offlineComplete: false },
    waiting: {
      waitingUploads: 0,
      eligible: false,
      reason: null,
      timeoutTakeoverAvailable: false,
      canRetry: false,
      messageKey: "objectStoreSync.waiting.none",
    },
    conflict: {
      active: false,
      kind: null,
      canRetry: false,
      messageKey: "objectStoreSync.conflict.none",
    },
    config: null,
    lastFailure: null,
    credentialRequired: false,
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
  });
});

describe("SettingsView close behavior", () => {
  it("shows the persisted exit preference instead of the background default", async () => {
    render(<SettingsView onClose={() => undefined} />);

    await waitFor(() => {
      expect(screen.getByLabelText("退出应用")).toBeChecked();
    });
    expect(screen.getByLabelText("最小化到托盘")).not.toBeChecked();
  });
});

describe("SettingsView library rescan", () => {
  it("starts a scan for the active library and reports completion", async () => {
    render(<SettingsView onClose={() => undefined} />);

    const button = await screen.findByTestId("rescan-library-button");
    // The button stays disabled until the asynchronous `library_status` read
    // resolves the active root. Clicking it while disabled is a no-op, so
    // wait for it to become clickable before firing.
    await waitFor(() => {
      expect(button).toBeEnabled();
    });
    fireEvent.click(button);

    await waitFor(() => {
      expect(button).toHaveTextContent("重新扫描");
    });
    const scanCall = (invoke as unknown as { mock: { calls: unknown[][] } }).mock.calls.find(
      ([command]) => command === "start_scan",
    );
    expect(scanCall).toEqual(["start_scan", { root: "root-1" }]);
    expect(screen.getByRole("status")).toHaveTextContent("音乐库已重新扫描");
    expect(screen.getByRole("status")).toHaveClass("settings-note", "is-success");
  });

  it("shows individual scan diagnostics from settings", async () => {
    mocks.setInvoke("start_scan", {
      generation: 4,
      cancelled: false,
      state: "Completed",
      discovered: 1,
      processed: 1,
      created: 0,
      updated: 0,
      missing: 0,
      skipped: 0,
      failed: 1,
      issues: [
        {
          relativePath: "media/重复.flac",
          code: "duplicate_content",
          message: "内容已由另一首歌曲收录",
          songCreated: false,
        },
      ],
    });
    render(<SettingsView onClose={() => undefined} />);

    const button = await screen.findByTestId("rescan-library-button");
    await waitFor(() => {
      expect(button).toBeEnabled();
    });
    fireEvent.click(button);
    expect(await screen.findByTestId("scan-report-dialog")).toBeInTheDocument();
    expect(await screen.findByText("media/重复.flac")).toBeInTheDocument();
    expect(await screen.findByText("内容已由另一首歌曲收录")).toBeInTheDocument();
  });

  it("disables rescan when no library root is configured", async () => {
    mocks.setInvoke("library_status", {
      configured: false,
      readOnly: false,
      unavailable: false,
      scanning: false,
    });
    render(<SettingsView onClose={() => undefined} />);

    expect(await screen.findByTestId("rescan-library-button")).toBeDisabled();
  });

  it("disables rescan while another scan is already running", async () => {
    mocks.setInvoke("library_status", {
      configured: true,
      readOnly: false,
      unavailable: false,
      scanning: true,
      activeRoot: "root-1",
    });
    render(<SettingsView onClose={() => undefined} />);

    const button = await screen.findByTestId("rescan-library-button");
    expect(button).toBeDisabled();
    expect(button).toHaveTextContent("正在扫描");
  });

  it("disables rescan while the directory picker is active", async () => {
    let resolvePicker!: (value: null) => void;
    mocks.setInvoke(
      "choose_library_root",
      new Promise<null>((resolve) => (resolvePicker = resolve)),
    );
    render(<SettingsView onClose={() => undefined} />);

    act(() => fireEvent.click(screen.getByTestId("storage-directory-button")));
    expect(await screen.findByTestId("rescan-library-button")).toBeDisabled();
    act(() => resolvePicker(null));
  });

  it("reports a scan failure without claiming that metadata was updated", async () => {
    mocks.setInvoke("start_scan", new Error("scan failed"));
    render(<SettingsView onClose={() => undefined} />);

    const button = await screen.findByTestId("rescan-library-button");
    await waitFor(() => {
      expect(button).toBeEnabled();
    });
    fireEvent.click(button);

    const failure = await screen.findByText("音乐库扫描失败，请稍后重试");
    expect(failure).toHaveAttribute("role", "alert");
    expect(failure).toHaveClass("settings-note", "is-error");
  });
});

describe("SettingsView panel mounting", () => {
  it("unmounts the general panel and stops its recovery status query when switching to sync", async () => {
    mocks.setInvoke("library_recovery_status", {
      root: "root-1",
      readOnly: false,
      directoryHeadSeq: 1,
      projectedSeq: 1,
      needsProjection: false,
      legacyUnverified: false,
      issues: [],
      outcome: { kind: "complete", operationId: null },
    });
    const invocationSpy = invoke as unknown as { mock: { calls: unknown[][] } };
    // The mock records calls across tests in this file; only count this one.
    const previousCalls = invocationSpy.mock.calls.length;
    const recoveryCalls = () =>
      invocationSpy.mock.calls
        .slice(previousCalls)
        .filter(([command]) => command === "library_recovery_status").length;

    render(<SettingsView onClose={() => undefined} />);

    // 通用 is the initial panel, so it owns the recovery query while active.
    await waitFor(() => expect(recoveryCalls()).toBe(1));
    expect(screen.getByRole("tabpanel", { name: "通用" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: "同步" }));

    // Only the active panel is mounted: the general panel (and the recovery
    // query it owns) leaves the tree instead of being hidden with `hidden`.
    expect(screen.queryByRole("tabpanel", { name: "通用" })).not.toBeInTheDocument();
    expect(screen.getByRole("tabpanel", { name: "同步" })).toBeInTheDocument();

    // Let any stray effect run; switching must not query the general panel.
    await act(async () => {
      await Promise.resolve();
    });
    expect(recoveryCalls()).toBe(1);
  });

  it("does not accumulate sync polling timers or status subscriptions across tabs", async () => {
    mocks.setInvoke("sync_status", {
      ...syncStatus(),
      enabled: true,
      role: "host",
      state: "hosting",
      sessionId: 1,
      eventSequence: 1,
      libraryId: "library-1",
      localRoot: "root-1",
    });
    mocks.setInvoke("sync_authorized_peers", []);
    mocks.setInvoke("sync_conflicts", []);
    mocks.setInvoke("local_lan_addresses", []);
    mocks.setInvoke("create_sync_pairing_code", {
      code: "123456",
      expiresAtUnixMs: Date.now() + 60_000,
    });

    // Each sync tab owns a status subscription and the LAN tab also polls the
    // authorized peers every 5 s. Both must be released when the tab or the
    // sync module unmounts, so switching repeatedly may not leave a copy behind.
    // jsdom runs on Node's timers here, so an interval handle is an object,
    // not a number: track it as `unknown` and match by identity.
    const originalSetInterval = window.setInterval.bind(window);
    const originalClearInterval = window.clearInterval.bind(window);
    const liveIntervals = new Set<unknown>();
    const setIntervalSpy = vi.spyOn(window, "setInterval").mockImplementation(((
      ...args: Parameters<typeof originalSetInterval>
    ) => {
      const id = originalSetInterval(...args);
      liveIntervals.add(id);
      return id;
    }) as unknown as typeof window.setInterval);
    const clearIntervalSpy = vi.spyOn(window, "clearInterval").mockImplementation(((
      id?: Parameters<typeof originalClearInterval>[0],
    ) => {
      liveIntervals.delete(id);
      originalClearInterval(id);
    }) as unknown as typeof window.clearInterval);
    const listenMock = vi.mocked(listen);
    const originalListen = listenMock.getMockImplementation()!;
    let activeSubscriptions = 0;
    listenMock.mockImplementation((async (event: string, handler: () => void) => {
      activeSubscriptions += 1;
      const stop = await originalListen(event, handler);
      return () => {
        activeSubscriptions -= 1;
        stop();
      };
    }) as unknown as typeof listen);

    try {
      render(<SettingsView onClose={() => undefined} />);
      const cycles: {
        lan: { intervals: number; subscriptions: number };
        objectStore: { intervals: number; subscriptions: number };
      }[] = [];
      for (let cycle = 0; cycle < 3; cycle += 1) {
        fireEvent.click(screen.getByRole("tab", { name: "同步" }));
        // The selected sync tab is retained across module switches, so start
        // each cycle from the LAN tab explicitly.
        fireEvent.click(screen.getByRole("tab", { name: "局域网同步" }));
        await waitFor(() =>
          expect(screen.getByTestId("lan-sync-state")).toHaveTextContent("正在作为主机运行"),
        );
        const lan = { intervals: liveIntervals.size, subscriptions: activeSubscriptions };

        fireEvent.click(screen.getByRole("tab", { name: "对象存储同步" }));
        await screen.findByTestId("object-store-buckets");
        const objectStore = { intervals: liveIntervals.size, subscriptions: activeSubscriptions };

        fireEvent.click(screen.getByRole("tab", { name: "通用" }));
        expect(screen.queryByRole("tabpanel", { name: "同步" })).not.toBeInTheDocument();
        await waitFor(() => expect(activeSubscriptions).toBe(0));
        expect(liveIntervals.size).toBe(0);
        cycles.push({ lan, objectStore });
      }

      // Only the visible sync tab is mounted: LAN owns one interval and one
      // status subscription; the object-store tab releases them and keeps only
      // its own status subscription.
      expect(cycles).toEqual([
        {
          lan: { intervals: 1, subscriptions: 1 },
          objectStore: { intervals: 0, subscriptions: 1 },
        },
        {
          lan: { intervals: 1, subscriptions: 1 },
          objectStore: { intervals: 0, subscriptions: 1 },
        },
        {
          lan: { intervals: 1, subscriptions: 1 },
          objectStore: { intervals: 0, subscriptions: 1 },
        },
      ]);
    } finally {
      listenMock.mockImplementation(originalListen);
      setIntervalSpy.mockRestore();
      clearIntervalSpy.mockRestore();
    }
  });
});

describe("SettingsView sync tabs", () => {
  it("shows LAN sync and object store sync in separate tabs and mounts only the active one", async () => {
    renderSyncSettings();

    const lanTab = screen.getByRole("tab", { name: "局域网同步" });
    const objectStoreTab = screen.getByRole("tab", { name: "对象存储同步" });
    expect(lanTab).toHaveAttribute("aria-selected", "true");
    expect(objectStoreTab).toHaveAttribute("aria-selected", "false");
    expect(await screen.findByTestId("lan-sync-state")).toBeInTheDocument();
    expect(screen.queryByTestId("object-store-buckets")).not.toBeInTheDocument();
    expect(screen.getByRole("tabpanel", { name: "局域网同步" })).toBeInTheDocument();

    fireEvent.click(objectStoreTab);

    expect(lanTab).toHaveAttribute("aria-selected", "false");
    expect(objectStoreTab).toHaveAttribute("aria-selected", "true");
    expect(await screen.findByTestId("object-store-buckets")).toBeInTheDocument();
    expect(screen.queryByTestId("lan-sync-state")).not.toBeInTheDocument();
    expect(screen.getByRole("tabpanel", { name: "对象存储同步" })).toBeInTheDocument();
    expect(screen.queryByRole("tabpanel", { name: "局域网同步" })).not.toBeInTheDocument();
  });

  it("switches sync tabs with the arrow, Home and End keys", () => {
    renderSyncSettings();

    const lanTab = screen.getByRole("tab", { name: "局域网同步" });
    const objectStoreTab = screen.getByRole("tab", { name: "对象存储同步" });
    lanTab.focus();
    fireEvent.keyDown(lanTab, { key: "ArrowRight" });
    expect(objectStoreTab).toHaveAttribute("aria-selected", "true");
    expect(objectStoreTab).toHaveFocus();

    fireEvent.keyDown(objectStoreTab, { key: "Home" });
    expect(lanTab).toHaveAttribute("aria-selected", "true");
    expect(lanTab).toHaveFocus();

    fireEvent.keyDown(lanTab, { key: "End" });
    expect(objectStoreTab).toHaveAttribute("aria-selected", "true");

    fireEvent.keyDown(objectStoreTab, { key: "ArrowLeft" });
    expect(lanTab).toHaveAttribute("aria-selected", "true");
    expect(lanTab).toHaveFocus();
  });

  it("keeps the selected sync tab when switching to another settings module and back", async () => {
    renderSyncSettings();

    fireEvent.click(screen.getByRole("tab", { name: "对象存储同步" }));
    fireEvent.click(screen.getByRole("tab", { name: "通用" }));
    fireEvent.click(screen.getByRole("tab", { name: "同步" }));

    expect(screen.getByRole("tab", { name: "对象存储同步" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(await screen.findByTestId("object-store-buckets")).toBeInTheDocument();
  });
});

describe("SettingsView LAN sync preferences", () => {
  it("ignores old sessions and events for another selected library", async () => {
    const connected = {
      ...syncStatus(),
      enabled: true,
      role: "peer",
      state: "connected",
      sessionId: 2,
      eventSequence: 5,
      libraryId: "library-1",
      localRoot: "root-1",
    };
    mocks.setInvoke("sync_status", connected);
    mocks.setInvoke("library_status", {
      configured: true,
      readOnly: false,
      unavailable: false,
      scanning: false,
      activeRoot: "root-1",
      activeRootPath: "/music",
    });
    renderSyncSettings();
    // The panel can only tell a foreign-root event from its own once the
    // active library root is known, and `library_status` resolves
    // asynchronously. The path line only shows the resolved root, so wait for
    // it before emitting cross-root events. (The general panel that used to
    // carry the rescan button is not mounted while the sync tab is active.)
    await screen.findByText("/music");
    await screen.findByText("已连接");
    act(() =>
      mocks.emit(SYNC_STATUS_EVENT, {
        ...connected,
        sessionId: 1,
        eventSequence: 100,
        state: "failed",
      }),
    );
    act(() =>
      mocks.emit(SYNC_STATUS_EVENT, {
        ...connected,
        sessionId: 3,
        eventSequence: 100,
        localRoot: "root-2",
        state: "failed",
      }),
    );
    act(() =>
      mocks.emit(SYNC_STATUS_EVENT, {
        ...connected,
        eventSequence: 6,
        libraryId: "library-other",
        state: "failed",
      }),
    );
    expect(screen.getByTestId("lan-sync-state")).toHaveTextContent("已连接");
    act(() => mocks.emit(SYNC_STATUS_EVENT, { ...connected, eventSequence: 6, state: "paused" }));
    expect(screen.getByTestId("lan-sync-state")).toHaveTextContent("已暂停");
  });

  it("reads the native disabled state and keeps the service opt-in", async () => {
    renderSyncSettings();

    await screen.findByTestId("lan-sync-state");
    expect(screen.getByTestId("lan-sync-state")).toHaveTextContent("已关闭");
    expect(screen.queryByTestId("lan-sync-start")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("radio", { name: "主机" }));
    fireEvent.change(screen.getByPlaceholderText("192.168.1.20"), {
      target: { value: "192.168.1.20" },
    });
    expect(screen.getByTestId("lan-sync-start")).toBeEnabled();
  });

  it("shows a pending background restoration instead of a closed session", async () => {
    // The startup path never waits for the restoration, so the pending
    // attempt has to be visible instead of looking like a closed session.
    mocks.setInvoke("sync_status", {
      ...syncStatus(),
      state: "restoring",
      sessionIntent: "enabled",
      libraryId: "library-1",
      localRoot: "root-1",
      restoreAttempts: 1,
    });
    renderSyncSettings();

    await screen.findByTestId("lan-sync-state");
    expect(screen.getByTestId("lan-sync-state")).toHaveTextContent("正在恢复上次的同步会话…");
  });

  it("requires confirmation and reports the preserved host recovery archive", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
    mocks.setInvoke("recover_restored_host", {
      recoveryId: "recovery-1",
      localRoot: "root-1",
      previousBinding: { libraryId: "lib-1", authorityId: "host-old", epoch: 1 },
      replacementBinding: { libraryId: "lib-1", authorityId: "host-new", epoch: 2 },
      pendingCount: 3,
      conflictCount: 1,
    });
    renderSyncSettings();

    fireEvent.click(screen.getByRole("radio", { name: "主机" }));
    fireEvent.click(await screen.findByTestId("lan-sync-recover-host"));

    expect(confirm).toHaveBeenCalledOnce();
    expect(invoke).toHaveBeenCalledWith("recover_restored_host", {});
    expect(await screen.findByTestId("lan-sync-recovery-receipt")).toHaveTextContent(
      "保留 3 项待处理修改和 1 项冲突",
    );
    confirm.mockRestore();
  });

  it("does not start host recovery when the user cancels its confirmation", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    const invocationSpy = invoke as unknown as { mock: { calls: unknown[][] } };
    const previousCalls = invocationSpy.mock.calls.length;
    renderSyncSettings();

    fireEvent.click(screen.getByRole("radio", { name: "主机" }));
    fireEvent.click(await screen.findByTestId("lan-sync-recover-host"));

    expect(confirm).toHaveBeenCalledOnce();
    expect(invocationSpy.mock.calls.slice(previousCalls)).not.toContainEqual([
      "recover_restored_host",
      {},
    ]);
    expect(screen.queryByTestId("lan-sync-recovery-receipt")).not.toBeInTheDocument();
    confirm.mockRestore();
  });

  it("shows the native provisioning failure without claiming a connection", async () => {
    mocks.setInvoke("host_start", new Error("sync.unconfigured"));
    renderSyncSettings();

    await screen.findByTestId("lan-sync-state");
    fireEvent.click(screen.getByRole("radio", { name: "主机" }));
    fireEvent.change(screen.getByPlaceholderText("192.168.1.20"), {
      target: { value: "192.168.1.20" },
    });
    fireEvent.click(screen.getByTestId("lan-sync-start"));

    expect(await screen.findByRole("alert")).toHaveTextContent("同步服务尚未完成安全配置");
    expect(screen.getByTestId("lan-sync-state")).toHaveTextContent("已关闭");
    expect(invoke).toHaveBeenCalledWith("host_start", { address: "192.168.1.20" });
  });

  it("distinguishes a deliberate stop from a paused library", async () => {
    mocks.setInvoke("sync_status", {
      ...syncStatus(),
      sessionIntent: "stopped",
      libraryId: "library-1",
      localRoot: "root-1",
    });
    renderSyncSettings();

    await screen.findByTestId("lan-sync-state");
    expect(screen.getByTestId("lan-sync-state")).toHaveTextContent("已停止（配对关系保留）");
    expect(screen.getByTestId("lan-sync-stopped-hint")).toHaveTextContent("重新启动即可继续");
    act(() =>
      mocks.emit(SYNC_STATUS_EVENT, {
        ...syncStatus(),
        sessionIntent: "paused",
        state: "paused",
        sessionId: 1,
        eventSequence: 2,
        libraryId: "library-1",
        localRoot: "root-1",
      }),
    );
    expect(screen.getByTestId("lan-sync-state")).toHaveTextContent(
      "已暂停（配对关系保留，可继续）",
    );
  });

  it("surfaces exhausted startup restoration with an explicit retry", async () => {
    mocks.setInvoke("sync_status", {
      ...syncStatus(),
      sessionIntent: "enabled",
      restoreExhausted: true,
      state: "failed",
      libraryId: "library-1",
      localRoot: "root-1",
    });
    mocks.setInvoke("sync_restore_retry", {
      ...syncStatus(),
      sessionIntent: "enabled",
      state: "connected",
      enabled: true,
      // A newer session is required: exhaustion belongs to the fenced session
      // that gave up, so only a new session may replace it.
      sessionId: 1,
      eventSequence: 1,
      libraryId: "library-1",
      localRoot: "root-1",
    });
    renderSyncSettings();

    expect(await screen.findByTestId("lan-sync-state")).toHaveTextContent(
      "自动恢复已停止尝试；可手动重试恢复",
    );
    fireEvent.click(screen.getByTestId("lan-sync-restore-retry"));

    expect(invoke).toHaveBeenCalledWith("sync_restore_retry", {});
    await waitFor(() => expect(screen.getByTestId("lan-sync-state")).toHaveTextContent("已连接"));
  });

  it("explains that stopping a host keeps pairing and cache, unlike leaving", async () => {
    mocks.setInvoke("sync_status", {
      ...syncStatus(),
      enabled: true,
      role: "host",
      state: "hosting",
      sessionId: 2,
      eventSequence: 3,
      libraryId: "library-1",
      localRoot: "root-1",
    });
    renderSyncSettings();

    expect(await screen.findByText(/停止服务会保留配对关系与已下载媒体缓存/)).toBeVisible();
    expect(screen.getByRole("button", { name: "解除同步…" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "停止主机服务" })).toBeEnabled();
  });

  it("renders hosts returned by native LAN discovery", async () => {
    mocks.setInvoke("discover_hosts", [
      {
        name: "Echo 主机",
        addresses: ["192.168.1.10"],
        port: 43000,
        deviceId: "device-1",
        protocolVersion: "1",
      },
    ]);
    renderSyncSettings();

    await screen.findByTestId("lan-sync-state");
    fireEvent.click(screen.getByRole("button", { name: "搜索局域网主机" }));

    expect(await screen.findByTestId("lan-sync-hosts")).toHaveTextContent("Echo 主机");
    expect(screen.getByTestId("lan-sync-hosts")).toHaveTextContent("192.168.1.10:43000");
  });

  it("lets a peer join with a host IP and six-digit pairing code", async () => {
    mocks.setInvoke("discover_hosts", [
      {
        name: "Echo 主机",
        addresses: ["192.168.1.10"],
        port: 43000,
        deviceId: "device-1",
        protocolVersion: "1",
      },
    ]);
    mocks.setInvoke("request_sync_pairing", {
      enabled: true,
      role: "peer",
      state: "connected",
      sessionId: 1,
      eventSequence: 1,
      libraryId: "library-1",
      localRoot: "root-1",
      address: "https://192.168.1.10:50826",
      lastError: null,
    });
    renderSyncSettings();

    await screen.findByTestId("lan-sync-state");
    fireEvent.click(screen.getByRole("button", { name: "搜索局域网主机" }));
    fireEvent.click(await screen.findByRole("button", { name: "使用主机 Echo 主机 的地址" }));
    // The label also carries the help text, so match by substring.
    expect(screen.getByLabelText(/主机 IP/)).toHaveValue("192.168.1.10");

    fireEvent.change(screen.getByLabelText(/六位验证码/), {
      target: { value: "123456" },
    });
    fireEvent.click(screen.getByRole("button", { name: "加入" }));

    await screen.findByText("已连接");
    expect(invoke).toHaveBeenCalledWith("request_sync_pairing", {
      code: "123456",
      hostAddress: "192.168.1.10",
    });
  });

  it.each([
    ["sync.pairingCodeInvalid", "检查 IP 和六位验证码是否正确"],
    ["sync.pairingConnectionFailed", "网络或 TLS 连接失败"],
    ["sync.pairingProtocolFailed", "两端 Echo 构建兼容"],
  ])("reports pairing failure %s without claiming a successful join", async (errorKey, message) => {
    mocks.setInvoke("request_sync_pairing", new Error(errorKey));
    renderSyncSettings();

    await screen.findByTestId("lan-sync-state");
    fireEvent.change(screen.getByLabelText(/主机 IP/), {
      target: { value: "192.168.1.10" },
    });
    fireEvent.change(screen.getByLabelText(/六位验证码/), {
      target: { value: "123456" },
    });
    fireEvent.click(screen.getByRole("button", { name: "加入" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(message);
    expect(screen.getByTestId("lan-sync-state")).toHaveTextContent("已关闭");
    expect(screen.getByLabelText(/六位验证码/)).toHaveValue("123456");
  });

  it("reports a LAN bind permission failure without claiming the host started", async () => {
    mocks.setInvoke("host_start", new Error("sync.bindFailed"));
    renderSyncSettings();

    await screen.findByTestId("lan-sync-state");
    fireEvent.click(screen.getByRole("radio", { name: "主机" }));
    fireEvent.change(screen.getByPlaceholderText("192.168.1.20"), {
      target: { value: "192.168.1.20" },
    });
    fireEvent.click(screen.getByTestId("lan-sync-start"));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "从自动识别的地址中选择当前网络地址",
    );
    expect(screen.getByTestId("lan-sync-state")).toHaveTextContent("已关闭");
  });

  it("reports an offline host without clearing the entered pairing details", async () => {
    mocks.setInvoke("request_sync_pairing", new Error("sync.pairingHostUnavailable"));
    renderSyncSettings();

    await screen.findByTestId("lan-sync-state");
    fireEvent.change(screen.getByLabelText(/主机 IP/), {
      target: { value: "192.168.1.10" },
    });
    fireEvent.change(screen.getByLabelText(/六位验证码/), {
      target: { value: "123456" },
    });
    fireEvent.click(screen.getByRole("button", { name: "加入" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("主机未能登记设备凭据");
    expect(screen.getByTestId("lan-sync-state")).toHaveTextContent("已关闭");
    expect(screen.getByLabelText(/主机 IP/)).toHaveValue("192.168.1.10");
  });

  it("cancels an unfinished pairing flow when switching away from the peer role", async () => {
    const invocationSpy = invoke as unknown as { mock: { calls: unknown[][] } };
    const previousCalls = invocationSpy.mock.calls.length;
    renderSyncSettings();

    await screen.findByTestId("lan-sync-state");
    fireEvent.change(screen.getByLabelText(/主机 IP/), {
      target: { value: "192.168.1.10" },
    });
    fireEvent.change(screen.getByLabelText(/六位验证码/), {
      target: { value: "123456" },
    });
    fireEvent.click(screen.getByRole("radio", { name: "主机" }));
    fireEvent.click(screen.getByRole("radio", { name: "加入设备" }));

    expect(screen.getByLabelText(/主机 IP/)).toHaveValue("");
    expect(screen.getByLabelText(/六位验证码/)).toHaveValue("");
    expect(invocationSpy.mock.calls.slice(previousCalls)).not.toContainEqual([
      "request_sync_pairing",
      { code: "123456", hostAddress: "192.168.1.10" },
    ]);
  });

  it("revokes an enrolled device from the host list without erasing the local library", async () => {
    mocks.setInvoke("sync_status", {
      ...syncStatus(),
      enabled: true,
      role: "host",
      state: "hosting",
      sessionId: 1,
      eventSequence: 1,
      libraryId: "library-1",
      localRoot: "root-1",
      address: "https://192.168.1.5:50826",
    });
    mocks.setInvoke("sync_authorized_peers", [{ deviceId: "device-b", displayName: "客厅笔记本" }]);
    mocks.setInvoke("revoke_device", null);
    renderSyncSettings();

    await screen.findByTestId("lan-sync-peers");
    expect(await screen.findByTestId("lan-sync-revoke-device-b")).toBeEnabled();

    fireEvent.click(screen.getByTestId("lan-sync-revoke-device-b"));
    expect(await screen.findByTestId("lan-sync-peers")).toHaveTextContent("还没有设备加入");
    expect(await screen.findByTestId("lan-sync-state")).toHaveTextContent("主机");
    expect(invoke).toHaveBeenCalledWith("revoke_device", { deviceId: "device-b" });
  });

  it("reports a revoke failure without removing the peer from the list", async () => {
    mocks.setInvoke("sync_status", {
      ...syncStatus(),
      enabled: true,
      role: "host",
      state: "hosting",
      sessionId: 1,
      eventSequence: 1,
      libraryId: "library-1",
      localRoot: "root-1",
      address: "https://192.168.1.5:50826",
    });
    mocks.setInvoke("sync_authorized_peers", [{ deviceId: "device-b", displayName: "客厅笔记本" }]);
    mocks.setInvoke("revoke_device", new Error("sync.busy"));
    renderSyncSettings();

    fireEvent.click(await screen.findByTestId("lan-sync-revoke-device-b"));

    expect(await screen.findByRole("alert")).toHaveTextContent("撤销设备「客厅笔记本」失败");
    expect(screen.getByTestId("lan-sync-peers")).toHaveTextContent("客厅笔记本");
  });
});

function renderSyncSettings() {
  render(<SettingsView onClose={() => undefined} />);
  fireEvent.click(screen.getByRole("tab", { name: "同步" }));
}

describe("SettingsView notch player", () => {
  // `detectPlatform()` honours a preset on <html>, which is how the browser e2e
  // harness forces a platform; using it here keeps the test off user agents.
  beforeEach(() => {
    document.documentElement.dataset.platform = "macos";
  });
  afterEach(() => {
    delete document.documentElement.dataset.platform;
  });

  it("shows an enabled, on-by-default switch when the Mac has a notch", async () => {
    mocks.setInvoke("get_notch_player_state", { available: true, enabled: true });
    render(<SettingsView onClose={() => undefined} />);

    const toggle = await screen.findByRole("switch", { name: "刘海播放器" });
    expect(toggle).toBeEnabled();
    expect(toggle).toBeChecked();
  });

  it("greys the switch out on a Mac without a notch and keeps the stored value", async () => {
    mocks.setInvoke("get_notch_player_state", { available: false, enabled: true });
    render(<SettingsView onClose={() => undefined} />);

    const toggle = await screen.findByRole("switch", { name: "刘海播放器" });
    expect(toggle).toBeDisabled();
    // The unavailable state must not silently rewrite the user's choice.
    expect(toggle).toBeChecked();
    expect(screen.getByText("此 Mac 没有刘海屏，无法使用该入口。")).toBeInTheDocument();
  });

  it("cannot be toggled while unavailable", async () => {
    mocks.setInvoke("get_notch_player_state", { available: false, enabled: false });
    render(<SettingsView onClose={() => undefined} />);

    const toggle = await screen.findByRole("switch", { name: "刘海播放器" });
    fireEvent.click(toggle);
    expect(
      (invoke as unknown as { mock: { calls: unknown[][] } }).mock.calls.filter(
        ([command]) => command === "set_notch_player_enabled",
      ),
    ).toHaveLength(0);
  });

  it("persists the preference and adopts the answered state", async () => {
    mocks.setInvoke("get_notch_player_state", { available: true, enabled: true });
    mocks.setInvoke("set_notch_player_enabled", { available: true, enabled: false });
    render(<SettingsView onClose={() => undefined} />);

    const toggle = await screen.findByRole("switch", { name: "刘海播放器" });
    fireEvent.click(toggle);

    await waitFor(() => {
      expect(
        (invoke as unknown as { mock: { calls: unknown[][] } }).mock.calls.find(
          ([command]) => command === "set_notch_player_enabled",
        ),
      ).toEqual(["set_notch_player_enabled", { enabled: false }]);
    });
    expect(toggle).not.toBeChecked();
  });

  it("is not rendered outside macOS", () => {
    delete document.documentElement.dataset.platform;
    mocks.setInvoke("get_notch_player_state", { available: true, enabled: true });
    render(<SettingsView onClose={() => undefined} />);
    expect(screen.queryByRole("switch", { name: "刘海播放器" })).not.toBeInTheDocument();
  });
});

describe("SettingsView shortcuts", () => {
  function renderShortcuts() {
    render(<SettingsView onClose={() => undefined} />);
    fireEvent.click(screen.getByRole("tab", { name: "快捷键" }));
  }

  it("lists the macOS menu accelerators alongside the playback hotkeys on a Mac", () => {
    vi.stubGlobal("navigator", { ...navigator, platform: "MacIntel" });
    renderShortcuts();

    // 裸键快捷键始终在列（issue #73 验收：加速键不得占用这些裸键）。
    expect(screen.getByLabelText("当前播放快捷键")).toHaveTextContent("播放 / 暂停");
    const menuList = screen.getByTestId("menu-shortcut-list");
    expect(menuList).toHaveTextContent("导入音乐文件");
    expect(menuList).toHaveTextContent("设置");
    expect(menuList).toHaveTextContent("搜索");
    expect(menuList).toHaveTextContent("切换视图");
    expect(menuList).toHaveTextContent("退出 Echo");
    // ⌘ 加速键不占用裸键：菜单行不含裸键动作名（播放/暂停走 Space）。
    expect(menuList).not.toHaveTextContent("播放 / 暂停");
    vi.unstubAllGlobals();
  });

  it("hides the menu accelerators on platforms without an app menu", () => {
    vi.stubGlobal("navigator", { ...navigator, platform: "Win32" });
    renderShortcuts();

    expect(screen.queryByTestId("menu-shortcut-list")).not.toBeInTheDocument();
    expect(screen.getByLabelText("当前播放快捷键")).toBeInTheDocument();
    vi.unstubAllGlobals();
  });
});

describe("SettingsView prototype shell", () => {
  it("uses the generated modal host and keyboard tabs, with a flat About surface", async () => {
    const onClose = vi.fn();
    render(<SettingsView onClose={onClose} />);

    expect(screen.getByTestId("settings")).toHaveClass("modal-layer", "settings-layer");
    expect(await screen.findByRole("dialog", { name: "设置" })).toHaveClass(
      "settings-panel",
      "modal-pop",
    );
    const general = screen.getByRole("tab", { name: "通用" });
    await waitFor(() => expect(general).toHaveFocus());

    fireEvent.keyDown(general, { key: "End" });
    const about = screen.getByRole("tab", { name: "关于" });
    expect(about).toHaveAttribute("aria-selected", "true");
    expect(about).toHaveFocus();
    expect(screen.getByRole("tabpanel", { name: "关于" }).querySelector("h2")).toBeNull();
    expect(document.querySelector(".about-content")).toBeInTheDocument();
    expect(document.querySelector(".about-principles")).toHaveTextContent("本地优先");
    expect(document.querySelector(".about-principles")).toHaveTextContent("桌面优先");

    fireEvent.keyDown(about, { key: "Home" });
    expect(general).toHaveAttribute("aria-selected", "true");
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledOnce();
  });
});

function syncStatus() {
  return {
    enabled: false,
    role: "none",
    state: "disabled",
    sessionId: 0,
    eventSequence: 0,
    catalogChanged: false,
    libraryId: null,
    localRoot: null,
    address: null,
    lastError: null,
    pendingChanges: null,
    pendingUploads: null,
    pendingDownloads: null,
    uploadedBytes: null,
    totalUploadBytes: null,
    downloadedBytes: null,
    totalDownloadBytes: null,
    mediaReady: null,
    sessionIntent: "stopped",
    restoreAttempts: null,
    restoreExhausted: false,
  };
}
