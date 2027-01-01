import {
  APPEARANCE_CHANGED_EVENT,
  OBJECT_STORE_SYNC_STATUS_EVENT,
  SYNC_STATUS_EVENT,
} from "../../ipc/ipc-types.generated";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SettingsView } from "./SettingsView";
import { AppearanceProvider } from "./appearance";
import { makeStatus } from "../sync/objectStoreSyncTestFixtures";

const mocks = (
  globalThis as unknown as {
    __echoTest: {
      setInvoke(command: string, value: unknown): void;
      emit(event: string, payload: unknown): void;
    };
  }
).__echoTest;

function renderSettings(onClose: () => void = () => undefined) {
  return render(
    <AppearanceProvider>
      <SettingsView onClose={onClose} />
    </AppearanceProvider>,
  );
}

beforeEach(() => {
  localStorage.clear();
  mocks.setInvoke("get_loudness_normalization", {
    preference: { schemaVersion: 1, enabled: false, mode: "track", preampDb: 0 },
    runtime: { gainDb: 0, status: "disabled", reason: null },
  });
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

describe("SettingsView normalization", () => {
  it("owns the only full editor on the general panel and rereads it after remounting", async () => {
    const enabled = {
      preference: { schemaVersion: 1, enabled: true, mode: "track", preampDb: 0 },
      runtime: { gainDb: 0, status: "noTags", reason: null },
    };
    mocks.setInvoke("set_loudness_normalization", enabled);
    const invocationSpy = vi.mocked(invoke);
    const previousReads = invocationSpy.mock.calls.filter(
      ([command]) => command === "get_loudness_normalization",
    ).length;
    renderSettings();

    const group = screen.getByTestId("normalization-controls");
    expect(group).toHaveClass("group-card", "normalization-settings");
    expect(group.closest('[role="tabpanel"]')).toHaveAttribute("id", "settings-panel-general");
    expect(document.querySelectorAll('[data-testid="normalization-controls"]')).toHaveLength(1);
    const toggle = screen.getByRole("switch", { name: "启用音量归一化" });
    await waitFor(() => expect(toggle).toBeEnabled());
    fireEvent.click(toggle);
    await waitFor(() => expect(toggle).toHaveAttribute("aria-checked", "true"));
    expect(invoke).toHaveBeenCalledWith("set_loudness_normalization", {
      preference: { schemaVersion: 1, enabled: true, mode: "track", preampDb: 0 },
    });

    fireEvent.click(screen.getByRole("tab", { name: "外观" }));
    expect(screen.queryByTestId("normalization-controls")).not.toBeInTheDocument();
    mocks.setInvoke("get_loudness_normalization", enabled);
    fireEvent.click(screen.getByRole("tab", { name: "通用" }));
    const remounted = screen.getByRole("switch", { name: "启用音量归一化" });
    await waitFor(() => expect(remounted).toHaveAttribute("aria-checked", "true"));
    expect(document.querySelectorAll('[data-testid="normalization-controls"]')).toHaveLength(1);
    expect(
      invocationSpy.mock.calls.filter(([command]) => command === "get_loudness_normalization")
        .length - previousReads,
    ).toBe(2);
  });
});

describe("SettingsView close behavior", () => {
  it("shows the persisted exit preference instead of the background default", async () => {
    renderSettings();

    await waitFor(() => {
      expect(screen.getByLabelText("退出应用")).toBeChecked();
    });
    expect(screen.getByLabelText("最小化到托盘")).not.toBeChecked();
  });
});

describe("SettingsView library rescan", () => {
  it("starts a scan for the active library and reports completion", async () => {
    renderSettings();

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
    const completion = screen.getByText("音乐库已重新扫描，封面和歌词信息已读取");
    expect(completion).toHaveClass("settings-note", "is-success");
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
    renderSettings();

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
    renderSettings();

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
    renderSettings();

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
    renderSettings();

    act(() => fireEvent.click(screen.getByTestId("storage-directory-button")));
    expect(await screen.findByTestId("rescan-library-button")).toBeDisabled();
    act(() => resolvePicker(null));
  });

  it("reports a scan failure without claiming that metadata was updated", async () => {
    mocks.setInvoke("start_scan", new Error("scan failed"));
    renderSettings();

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

    renderSettings();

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

  it("releases overview subscriptions and detail timers across repeated openings", async () => {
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

    const originalSetInterval = window.setInterval.bind(window);
    const originalClearInterval = window.clearInterval.bind(window);
    const originalSetTimeout = window.setTimeout.bind(window);
    const originalClearTimeout = window.clearTimeout.bind(window);
    const liveIntervals = new Set<unknown>();
    const liveTimeouts = new Set<unknown>();
    const setIntervalSpy = vi.spyOn(window, "setInterval").mockImplementation(((
      ...args: Parameters<typeof originalSetInterval>
    ) => {
      const id = originalSetInterval(...args);
      if (args[1] === 5_000) liveIntervals.add(id);
      return id;
    }) as unknown as typeof window.setInterval);
    const clearIntervalSpy = vi.spyOn(window, "clearInterval").mockImplementation(((
      id?: Parameters<typeof originalClearInterval>[0],
    ) => {
      liveIntervals.delete(id);
      originalClearInterval(id);
    }) as unknown as typeof window.clearInterval);
    const setTimeoutSpy = vi.spyOn(window, "setTimeout").mockImplementation(((
      ...args: Parameters<typeof originalSetTimeout>
    ) => {
      const id = originalSetTimeout(...args);
      if ((args[1] ?? 0) >= 10_000) liveTimeouts.add(id);
      return id;
    }) as unknown as typeof window.setTimeout);
    const clearTimeoutSpy = vi.spyOn(window, "clearTimeout").mockImplementation(((
      id?: Parameters<typeof originalClearTimeout>[0],
    ) => {
      liveTimeouts.delete(id);
      originalClearTimeout(id);
    }) as unknown as typeof window.clearTimeout);
    const listenMock = vi.mocked(listen);
    const originalListen = listenMock.getMockImplementation()!;
    let activeSubscriptions = 0;
    listenMock.mockImplementation((async (event: string, handler: () => void) => {
      if (event === APPEARANCE_CHANGED_EVENT) return originalListen(event, handler);
      activeSubscriptions += 1;
      const stop = await originalListen(event, handler);
      return () => {
        activeSubscriptions -= 1;
        stop();
      };
    }) as unknown as typeof listen);

    try {
      const view = renderSettings();
      const cycles: {
        overview: { intervals: number; timeouts: number; subscriptions: number };
        lan: { intervals: number; timeouts: number; subscriptions: number };
        objectStore: { intervals: number; timeouts: number; subscriptions: number };
      }[] = [];
      for (let cycle = 0; cycle < 3; cycle += 1) {
        fireEvent.click(screen.getByRole("tab", { name: "同步" }));
        await waitFor(() => expect(activeSubscriptions).toBe(2));
        const overview = {
          intervals: liveIntervals.size,
          timeouts: liveTimeouts.size,
          subscriptions: activeSubscriptions,
        };

        fireEvent.click(screen.getByTestId("sync-card-lan"));
        await screen.findByTestId("lan-sync-state");
        await waitFor(() => {
          expect(activeSubscriptions).toBe(3);
          expect(liveIntervals.size).toBe(1);
          expect(liveTimeouts.size).toBe(1);
        });
        const lan = {
          intervals: liveIntervals.size,
          timeouts: liveTimeouts.size,
          subscriptions: activeSubscriptions,
        };
        fireEvent.click(screen.getByTestId("sync-card-lan"));
        expect(screen.getAllByTestId("sync-detail-layer")).toHaveLength(1);

        fireEvent.click(screen.getByRole("button", { name: "关闭局域网同步详情" }));
        await waitFor(() => expect(activeSubscriptions).toBe(2));
        expect(liveIntervals.size).toBe(0);
        expect(liveTimeouts.size).toBe(0);

        fireEvent.click(screen.getByTestId("sync-card-object-store"));
        await screen.findByTestId("object-store-buckets");
        await waitFor(() => expect(activeSubscriptions).toBe(3));
        const objectStore = {
          intervals: liveIntervals.size,
          timeouts: liveTimeouts.size,
          subscriptions: activeSubscriptions,
        };

        fireEvent.click(screen.getByRole("tab", { name: "通用" }));
        expect(screen.queryByRole("tabpanel", { name: "同步" })).not.toBeInTheDocument();
        expect(screen.queryByTestId("sync-detail-layer")).not.toBeInTheDocument();
        await waitFor(() => expect(activeSubscriptions).toBe(0));
        expect(liveIntervals.size).toBe(0);
        expect(liveTimeouts.size).toBe(0);
        cycles.push({ overview, lan, objectStore });
      }

      expect(cycles).toEqual([
        {
          overview: { intervals: 0, timeouts: 0, subscriptions: 2 },
          lan: { intervals: 1, timeouts: 1, subscriptions: 3 },
          objectStore: { intervals: 0, timeouts: 0, subscriptions: 3 },
        },
        {
          overview: { intervals: 0, timeouts: 0, subscriptions: 2 },
          lan: { intervals: 1, timeouts: 1, subscriptions: 3 },
          objectStore: { intervals: 0, timeouts: 0, subscriptions: 3 },
        },
        {
          overview: { intervals: 0, timeouts: 0, subscriptions: 2 },
          lan: { intervals: 1, timeouts: 1, subscriptions: 3 },
          objectStore: { intervals: 0, timeouts: 0, subscriptions: 3 },
        },
      ]);

      fireEvent.click(screen.getByRole("tab", { name: "同步" }));
      fireEvent.click(screen.getByTestId("sync-card-lan"));
      await screen.findByTestId("lan-sync-state");
      view.unmount();
      await waitFor(() => expect(activeSubscriptions).toBe(0));
      expect(liveIntervals.size).toBe(0);
      expect(liveTimeouts.size).toBe(0);
    } finally {
      listenMock.mockImplementation(originalListen);
      setIntervalSpy.mockRestore();
      clearIntervalSpy.mockRestore();
      setTimeoutSpy.mockRestore();
      clearTimeoutSpy.mockRestore();
    }
  });
});

describe("SettingsView sync overview and details", () => {
  it("shows two cards and mounts only one corresponding detail", async () => {
    renderSettings();
    fireEvent.click(screen.getByRole("tab", { name: "同步" }));

    const lanCard = screen.getByTestId("sync-card-lan");
    const objectStoreCard = screen.getByTestId("sync-card-object-store");
    expect(lanCard).toHaveAttribute("aria-haspopup", "dialog");
    expect(objectStoreCard).toHaveAttribute("aria-haspopup", "dialog");
    expect(screen.queryByRole("tablist", { name: "同步方式" })).not.toBeInTheDocument();
    expect(screen.queryByTestId("lan-sync-state")).not.toBeInTheDocument();
    expect(screen.queryByTestId("object-store-buckets")).not.toBeInTheDocument();

    fireEvent.click(lanCard);
    const lanDialog = await screen.findByRole("dialog", { name: "局域网同步详情" });
    expect(lanDialog).toHaveClass("submodal-panel", "modal-pop");
    expect(lanDialog).toHaveAttribute("aria-modal", "true");
    expect(lanDialog).toHaveAttribute("aria-describedby", "sync-detail-description");
    expect(lanDialog.parentElement).toHaveClass("modal-layer", "sub-layer");
    expect(await screen.findByTestId("lan-sync-state")).toBeInTheDocument();
    expect(screen.queryByTestId("object-store-buckets")).not.toBeInTheDocument();

    fireEvent.click(lanCard);
    expect(screen.getAllByTestId("sync-detail-layer")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "关闭局域网同步详情" }));
    await waitFor(() => expect(screen.queryByTestId("sync-detail-layer")).not.toBeInTheDocument());

    fireEvent.click(objectStoreCard);
    expect(await screen.findByRole("dialog", { name: "对象存储同步详情" })).toBeInTheDocument();
    expect(await screen.findByTestId("object-store-buckets")).toBeInTheDocument();
    expect(screen.queryByTestId("lan-sync-state")).not.toBeInTheDocument();
    expect(screen.getAllByTestId("sync-detail-layer")).toHaveLength(1);
  });

  it("unmounts the detail when leaving sync and returns to cards on re-entry", async () => {
    renderSyncSettings("object-store");
    expect(await screen.findByTestId("object-store-buckets")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: "通用" }));
    expect(screen.queryByTestId("sync-detail-layer")).not.toBeInTheDocument();
    expect(screen.queryByTestId("object-store-buckets")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: "同步" }));
    expect(screen.getByTestId("sync-card-lan")).toBeInTheDocument();
    expect(screen.getByTestId("sync-card-object-store")).toBeInTheDocument();
    expect(screen.queryByTestId("sync-detail-layer")).not.toBeInTheDocument();
  });

  it("projects real summaries and native events without enabling sync from cards", async () => {
    const connected = {
      ...syncStatus(),
      enabled: true,
      role: "host",
      state: "hosting",
      sessionId: 1,
      eventSequence: 1,
      libraryId: "library-1",
      localRoot: "root-1",
      address: "https://192.168.1.5:50826",
    };
    mocks.setInvoke("sync_status", connected);
    mocks.setInvoke("object_store_sync_status", makeStatus());
    const invocationSpy = invoke as unknown as { mock: { calls: unknown[][] } };
    const previousCalls = invocationSpy.mock.calls.length;

    renderSettings();
    fireEvent.click(screen.getByRole("tab", { name: "同步" }));
    const lanCard = screen.getByTestId("sync-card-lan");
    const objectStoreCard = screen.getByTestId("sync-card-object-store");
    await waitFor(() =>
      expect(screen.getByTestId("sync-card-lan-status")).toHaveTextContent("正在作为主机运行"),
    );
    expect(lanCard).toHaveTextContent("主机");
    expect(lanCard).toHaveTextContent("https://192.168.1.5:50826");
    expect(screen.getByTestId("sync-card-object-store-status")).toHaveTextContent("已完整同步");
    expect(objectStoreCard).toHaveTextContent("https://s3.example.com");
    expect(objectStoreCard).toHaveTextContent("echo/library");
    expect(objectStoreCard).toHaveTextContent("us-east-1");
    expect(objectStoreCard).toHaveTextContent("已启用");

    const commands = invocationSpy.mock.calls.slice(previousCalls).map(([command]) => command);
    for (const command of [
      "host_start",
      "request_sync_pairing",
      "discover_hosts",
      "local_lan_addresses",
      "object_store_sync_configure",
      "object_store_sync_enable",
    ]) {
      expect(commands).not.toContain(command);
    }

    const paused = {
      ...connected,
      state: "paused",
      sessionIntent: "paused",
      eventSequence: 2,
    };
    act(() => mocks.emit(SYNC_STATUS_EVENT, paused));
    expect(screen.getByTestId("sync-card-lan-status")).toHaveTextContent("已暂停");
    act(() =>
      mocks.emit(
        OBJECT_STORE_SYNC_STATUS_EVENT,
        makeStatus({ paused: true, phase: "paused", syncState: "paused" }),
      ),
    );
    expect(screen.getByTestId("sync-card-object-store-status")).toHaveTextContent("已暂停");

    mocks.setInvoke("sync_status", paused);
    fireEvent.click(lanCard);
    expect(await screen.findByTestId("lan-sync-state")).toHaveTextContent("已暂停");
    act(() => mocks.emit(OBJECT_STORE_SYNC_STATUS_EVENT, makeStatus()));
    expect(screen.getByTestId("sync-card-object-store-status")).toHaveTextContent("已完整同步");
    fireEvent.click(screen.getByRole("button", { name: "关闭局域网同步详情" }));
    expect(screen.getByTestId("sync-card-object-store-status")).toHaveTextContent("已完整同步");
  });

  it("shows card loading and classified read failures", async () => {
    let rejectLan!: (cause: unknown) => void;
    let rejectObjectStore!: (cause: unknown) => void;
    mocks.setInvoke(
      "sync_status",
      new Promise<never>((_resolve, reject) => {
        rejectLan = reject;
      }),
    );
    mocks.setInvoke(
      "object_store_sync_status",
      new Promise<never>((_resolve, reject) => {
        rejectObjectStore = reject;
      }),
    );

    renderSettings();
    fireEvent.click(screen.getByRole("tab", { name: "同步" }));
    const lanCard = screen.getByTestId("sync-card-lan");
    const objectStoreCard = screen.getByTestId("sync-card-object-store");
    expect(lanCard).toHaveAttribute("aria-busy", "true");
    expect(objectStoreCard).toHaveAttribute("aria-busy", "true");
    expect(screen.getByTestId("sync-card-lan-status")).toHaveTextContent("正在读取");
    expect(screen.getByTestId("sync-card-object-store-status")).toHaveTextContent("正在读取");

    act(() => {
      rejectLan(new Error("raw-lan-detail"));
      rejectObjectStore(
        Object.assign(new Error("raw-object-store-detail"), {
          messageKey: "objectStoreSync.offline",
        }),
      );
    });
    await waitFor(() => {
      expect(lanCard).toHaveAttribute("aria-busy", "false");
      expect(objectStoreCard).toHaveAttribute("aria-busy", "false");
    });
    expect(screen.getByTestId("sync-card-lan-status")).toHaveTextContent("无法读取同步服务状态");
    expect(screen.getByTestId("sync-card-object-store-status")).toHaveTextContent("状态读取失败");
    expect(lanCard).toHaveTextContent("无法读取同步服务状态");
    expect(objectStoreCard).toHaveTextContent("当前离线");
    expect(document.body.textContent).not.toContain("raw-lan-detail");
    expect(document.body.textContent).not.toContain("raw-object-store-detail");
  });

  it("traps Tab, makes settings inert, and restores card focus on Escape and close", async () => {
    const onClose = vi.fn();
    renderSettings(onClose);
    fireEvent.click(screen.getByRole("tab", { name: "同步" }));
    const lanCard = screen.getByTestId("sync-card-lan");
    lanCard.focus();
    fireEvent.click(lanCard);

    const dialog = await screen.findByRole("dialog", { name: "局域网同步详情" });
    await screen.findByTestId("lan-sync-state");
    const close = screen.getByRole("button", { name: "关闭局域网同步详情" });
    await waitFor(() => expect(close).toHaveFocus());
    expect(screen.getByTestId("settings")).toHaveAttribute("inert", "");

    const focusable = Array.from(
      dialog.querySelectorAll<HTMLElement>(
        'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
      ),
    );
    const last = focusable.at(-1);
    if (!last) throw new Error("Expected a focusable sync detail control");
    fireEvent.keyDown(close, { key: "Tab", shiftKey: true });
    expect(last).toHaveFocus();
    fireEvent.keyDown(last, { key: "Tab" });
    expect(close).toHaveFocus();

    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("sync-detail-layer")).not.toBeInTheDocument());
    expect(onClose).not.toHaveBeenCalled();
    expect(lanCard).toHaveFocus();
    expect(screen.getByTestId("settings")).not.toHaveAttribute("inert");

    fireEvent.click(lanCard);
    await screen.findByRole("dialog", { name: "局域网同步详情" });
    fireEvent.click(screen.getByRole("button", { name: "关闭局域网同步详情" }));
    await waitFor(() => expect(screen.queryByTestId("sync-detail-layer")).not.toBeInTheDocument());
    expect(onClose).not.toHaveBeenCalled();
    expect(lanCard).toHaveFocus();
    expect(screen.getByTestId("settings")).not.toHaveAttribute("inert");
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
    // carry the rescan button is not mounted while sync details are open.)
    await screen.findByText("/music");
    await waitFor(() => expect(screen.getByTestId("lan-sync-state")).toHaveTextContent("已连接"));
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

    await waitFor(() => expect(screen.getByTestId("lan-sync-state")).toHaveTextContent("已连接"));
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

function renderSyncSettings(detail: "lan" | "object-store" = "lan") {
  renderSettings();
  fireEvent.click(screen.getByRole("tab", { name: "同步" }));
  fireEvent.click(
    screen.getByTestId(detail === "lan" ? "sync-card-lan" : "sync-card-object-store"),
  );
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
    renderSettings();

    const toggle = await screen.findByRole("switch", { name: "刘海播放器" });
    expect(toggle).toBeEnabled();
    expect(toggle).toBeChecked();
  });

  it("greys the switch out on a Mac without a notch and keeps the stored value", async () => {
    mocks.setInvoke("get_notch_player_state", { available: false, enabled: true });
    renderSettings();

    const toggle = await screen.findByRole("switch", { name: "刘海播放器" });
    expect(toggle).toBeDisabled();
    // The unavailable state must not silently rewrite the user's choice.
    expect(toggle).toBeChecked();
    expect(screen.getByText("此 Mac 没有刘海屏，无法使用该入口。")).toBeInTheDocument();
  });

  it("cannot be toggled while unavailable", async () => {
    mocks.setInvoke("get_notch_player_state", { available: false, enabled: false });
    renderSettings();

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
    renderSettings();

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
    renderSettings();
    expect(screen.queryByRole("switch", { name: "刘海播放器" })).not.toBeInTheDocument();
  });
});

describe("SettingsView shortcuts", () => {
  function renderShortcuts() {
    renderSettings();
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
    renderSettings(onClose);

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
