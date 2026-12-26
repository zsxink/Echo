import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  completedOutcome,
  makeAdapter,
  makeCleanupReport,
  makeDeletionReview,
  makeDeletionReviews,
  makeIdentityConflicts,
  makeInventory,
  makePlaylistConflicts,
  makePriorWriters,
  makeRepairInspection,
  makeRepairOutcome,
  sampleDigest,
} from "./objectStoreSyncTestFixtures";
import {
  ObjectStoreDeletionPanel,
  ObjectStoreIdentityPanel,
  ObjectStorePlaylistPanel,
  ObjectStorePriorWritersPanel,
} from "./ObjectStoreSyncResolutionPanels";
import { ObjectStoreInventoryPanel, ObjectStoreRepairPanel } from "./ObjectStoreSyncRepairPanels";

afterEach(() => {
  Reflect.deleteProperty(navigator, "clipboard");
  vi.restoreAllMocks();
});

describe("ObjectStoreIdentityPanel", () => {
  it("shows mapping ambiguity candidates and submits an explicit candidate selection", async () => {
    const identityConflicts = vi.fn(async () => makeIdentityConflicts());
    const identityResolve = vi.fn(async () => ({
      outcome: completedOutcome("objectStoreSync.identity.resolved"),
      resolved: 1,
      remaining: 0,
    }));
    const adapter = makeAdapter({ identityConflicts, identityResolve });
    render(<ObjectStoreIdentityPanel adapter={adapter} />);

    fireEvent.click(screen.getByTestId("object-store-identity-load"));
    const item = await screen.findByTestId("object-store-identity-item");
    expect(item).toHaveTextContent("歌曲一 · 存在多个候选");
    expect(item).toHaveTextContent("shared-1（远端一）");
    expect(item).toHaveTextContent("shared-2（远端二） · 本机已有");
    expect(screen.getByTestId("object-store-identity")).toHaveTextContent(
      "首发尚未完成，映射仅作候选",
    );

    fireEvent.click(within(item).getByLabelText("选择候选"));
    const select = within(item).getByLabelText("候选 song-1");
    expect(select).toBeEnabled();
    fireEvent.change(select, { target: { value: "shared-2" } });
    fireEvent.click(screen.getByTestId("object-store-identity-submit"));

    await waitFor(() =>
      expect(identityResolve).toHaveBeenCalledWith("identity-preview", [
        { kind: "select", localSongId: "song-1", sharedSongId: "shared-2" },
      ]),
    );
    expect(await screen.findByTestId("object-store-identity-notice")).toHaveTextContent(
      "映射决定已提交。 已处理 1 项，剩余 0 项。",
    );
    expect(screen.getByText("当前没有映射歧义。")).toBeInTheDocument();
  });

  it("defaults a unique suggestion to accept and an unresolved item to keep pending", async () => {
    const identityConflicts = vi.fn(async () =>
      makeIdentityConflicts({
        items: [
          {
            localSongId: "song-1",
            title: "唯一匹配歌曲",
            digest: sampleDigest,
            status: "unique",
            candidates: [
              {
                sharedSongId: "shared-1",
                title: "远端一",
                digest: sampleDigest,
                existsLocally: false,
              },
            ],
            suggestedSharedId: "shared-1",
          },
          {
            localSongId: "song-2",
            title: "待人工核对歌曲",
            digest: null,
            status: "review",
            candidates: [],
            suggestedSharedId: null,
          },
        ],
        totalSongs: 2,
      }),
    );
    const identityResolve = vi.fn(async () => ({
      outcome: completedOutcome("objectStoreSync.identity.resolved"),
      resolved: 1,
      remaining: 1,
    }));
    const adapter = makeAdapter({ identityConflicts, identityResolve });
    render(<ObjectStoreIdentityPanel adapter={adapter} />);

    fireEvent.click(screen.getByTestId("object-store-identity-load"));
    await screen.findByTestId("object-store-identity");
    const items = screen.getAllByTestId("object-store-identity-item");
    expect(items).toHaveLength(2);
    const second = items[1];
    if (!second) throw new Error("expected second identity item");
    expect(within(second).getByLabelText("选择候选")).toBeDisabled();

    fireEvent.click(screen.getByTestId("object-store-identity-submit"));
    await waitFor(() =>
      expect(identityResolve).toHaveBeenCalledWith("identity-preview", [
        { kind: "accept", localSongId: "song-1", sharedSongId: "shared-1" },
        { kind: "acknowledge", localSongId: "song-2" },
      ]),
    );
    expect(await screen.findByTestId("object-store-identity-notice")).toHaveTextContent(
      "已处理 1 项，剩余 1 项",
    );
    expect(screen.getAllByTestId("object-store-identity-item")).toHaveLength(2);
  });

  it("shows permission loss from the backend without clearing the pending items", async () => {
    const identityResolve = vi.fn(async () => {
      throw Object.assign(new Error("raw-permission-detail"), {
        code: "permission",
        messageKey: "objectStoreSync.permissionLost",
        retryable: true,
      });
    });
    const adapter = makeAdapter({ identityResolve });
    render(<ObjectStoreIdentityPanel adapter={adapter} />);
    fireEvent.click(screen.getByTestId("object-store-identity-load"));
    await screen.findByTestId("object-store-identity-item");
    fireEvent.click(screen.getByTestId("object-store-identity-submit"));

    expect(await screen.findByTestId("object-store-identity-error")).toHaveTextContent(
      "权限已丢失，操作已停止；没有删除任何内容",
    );
    expect(document.body.textContent).not.toContain("raw-permission-detail");
    expect(screen.getByTestId("object-store-identity-item")).toBeInTheDocument();
  });
});

describe("ObjectStorePlaylistPanel", () => {
  it("shows both playlist definitions and only renames the local playlist without overwrite or merge", async () => {
    const playlistRename = vi.fn(async (_playlistId: string, name: string) => ({
      outcome: completedOutcome("objectStoreSync.playlist.renamed"),
      playlistId: "pl-1",
      appliedName: name,
      remaining: 0,
    }));
    const adapter = makeAdapter({
      playlistConflicts: async () => makePlaylistConflicts(),
      playlistRename,
    });
    render(<ObjectStorePlaylistPanel adapter={adapter} />);

    fireEvent.click(screen.getByTestId("object-store-playlist-load"));
    const item = await screen.findByTestId("object-store-playlist-item");
    expect(item).toHaveTextContent("冲突名称：晨跑");
    expect(item).toHaveTextContent("远端等待定义");
    expect(item).toHaveTextContent("名称：晨跑");
    expect(item).toHaveTextContent("封面：cover-waiting");
    expect(item).toHaveTextContent("成员：5 首；延后 1；隐藏 2");
    expect(item).toHaveTextContent("本机定义");
    expect(item).toHaveTextContent("歌单 ID：local-pl-1");
    expect(item).toHaveTextContent("封面：cover-local");
    expect(item).toHaveTextContent("不会覆盖、合并或删除任一歌单");
    expect(screen.queryByRole("button", { name: /覆盖|合并|删除/ })).not.toBeInTheDocument();

    const nameInput = within(item).getByLabelText("新的本地歌单名称");
    expect(nameInput).toHaveValue("晨跑（本机）");
    fireEvent.change(nameInput, { target: { value: "   " } });
    fireEvent.click(screen.getByTestId("object-store-playlist-rename"));
    expect(await screen.findByTestId("object-store-playlist-error")).toHaveTextContent(
      "请输入新的本地歌单名称",
    );
    expect(playlistRename).not.toHaveBeenCalled();

    fireEvent.change(nameInput, { target: { value: "晨跑 本机" } });
    fireEvent.click(screen.getByTestId("object-store-playlist-rename"));
    await waitFor(() => expect(playlistRename).toHaveBeenCalledWith("pl-1", "晨跑 本机"));
    expect(await screen.findByTestId("object-store-playlist-notice")).toHaveTextContent(
      "本地歌单已重命名，未覆盖或合并远端歌单。 剩余 0 项。",
    );
    expect(screen.getByText("当前没有歌单重名冲突。")).toBeInTheDocument();
  });
});

describe("ObjectStoreDeletionPanel", () => {
  it("shows observed and latest records, requires confirmation for delete, and supports keep, undo, and reconfirm", async () => {
    const review = makeDeletionReview();
    const resolve = vi
      .fn()
      .mockResolvedValueOnce({
        outcome: completedOutcome("objectStoreSync.deletion.resolved"),
        review: null,
        messageKey: "objectStoreSync.deletion.resolved",
      })
      .mockResolvedValueOnce({
        outcome: completedOutcome("objectStoreSync.deletion.resolved"),
        review: null,
        messageKey: "objectStoreSync.deletion.resolved",
      })
      .mockResolvedValueOnce({
        outcome: completedOutcome("objectStoreSync.deletion.resolved"),
        review: null,
        messageKey: "objectStoreSync.deletion.resolved",
      })
      .mockResolvedValueOnce({
        outcome: completedOutcome("objectStoreSync.deletion.resolved"),
        review: { ...review, changed: false, changedCount: 0 },
        messageKey: "objectStoreSync.deletion.resolved",
      });
    const adapter = makeAdapter({
      deletionReviews: async () => makeDeletionReviews(),
      deletionResolve: resolve,
    });
    const onRefreshStatus = vi.fn();
    render(<ObjectStoreDeletionPanel adapter={adapter} onRefreshStatus={onRefreshStatus} />);

    fireEvent.click(screen.getByTestId("object-store-deletion-load"));
    const item = await screen.findByTestId("object-store-deletion-item");
    expect(item).toHaveTextContent("playlist · local-pl-1 ↔ shared-pl-1 · changed");
    expect(item).toHaveTextContent("变化 2 项，需要重新确认");
    expect(item).toHaveTextContent("已观察依赖");
    expect(item).toHaveTextContent("歌单成员");
    expect(item).toHaveTextContent("最新内容");
    expect(item).toHaveTextContent("新增成员");
    expect(screen.getByTestId("object-store-deletion-reconfirm")).toBeEnabled();

    const confirm = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValue(true);
    fireEvent.click(screen.getByTestId("object-store-deletion-delete"));
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(resolve).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("object-store-deletion-delete"));
    await waitFor(() => expect(resolve).toHaveBeenCalledWith("review-1", "publish_delete"));
    expect(await screen.findByTestId("object-store-deletion-notice")).toHaveTextContent(
      "删除范围决定已提交",
    );
    expect(screen.getByText("当前没有删除范围变化。")).toBeInTheDocument();
    expect(onRefreshStatus).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByTestId("object-store-deletion-load"));
    await screen.findByTestId("object-store-deletion-item");
    fireEvent.click(screen.getByTestId("object-store-deletion-keep"));
    await waitFor(() => expect(resolve).toHaveBeenCalledWith("review-1", "keep_remote"));
    expect(screen.getByText("当前没有删除范围变化。")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("object-store-deletion-load"));
    await screen.findByTestId("object-store-deletion-item");
    fireEvent.click(screen.getByTestId("object-store-deletion-undo"));
    await waitFor(() => expect(resolve).toHaveBeenCalledWith("review-1", "undo"));
    expect(screen.getByText("当前没有删除范围变化。")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("object-store-deletion-load"));
    await screen.findByTestId("object-store-deletion-item");
    fireEvent.click(screen.getByTestId("object-store-deletion-reconfirm"));
    await waitFor(() => expect(resolve).toHaveBeenCalledWith("review-1", "reconfirm"));
    await waitFor(() =>
      expect(screen.getByTestId("object-store-deletion-item")).not.toHaveTextContent("变化 2 项"),
    );
    expect(screen.getByTestId("object-store-deletion-reconfirm")).toBeDisabled();
  });
});

describe("ObjectStorePriorWritersPanel", () => {
  it("shows unprovable batches and differences, accepts current state, and only submits a new edit after confirmation", async () => {
    const resolve = vi.fn(async (writerId: string, decision: string) => ({
      outcome: completedOutcome(
        decision === "submit_new_edit"
          ? "objectStoreSync.prior.submitted"
          : "objectStoreSync.prior.accepted",
      ),
      writerId,
      accepted: true,
      messageKey:
        decision === "submit_new_edit"
          ? "objectStoreSync.prior.submitted"
          : "objectStoreSync.prior.accepted",
    }));
    const adapter = makeAdapter({
      priorWriters: async () => makePriorWriters(),
      priorWriterResolve: resolve,
    });
    const onRefreshStatus = vi.fn();
    render(<ObjectStorePriorWritersPanel adapter={adapter} onRefreshStatus={onRefreshStatus} />);

    fireEvent.click(screen.getByTestId("object-store-prior-load"));
    const item = await screen.findByTestId("object-store-prior-item");
    expect(item).toHaveTextContent("写入者 writer-1 · 待处理");
    expect(item).toHaveTextContent("待处理操作 3 项 · 冻结批次 12 · 终态 不可证明 · 仍待核对");
    expect(item).toHaveTextContent("favorite · song-1：收藏状态不同");
    expect(item).toHaveTextContent("本机：喜欢 · 远端：未喜欢");
    expect(item).toHaveTextContent("旧批次无法证明终态");
    expect(item).toHaveTextContent("不会自动重放旧成员、喜欢或统计");
    expect(resolve).not.toHaveBeenCalled();

    const confirm = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValue(true);
    fireEvent.click(screen.getByTestId("object-store-prior-submit"));
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(resolve).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("object-store-prior-submit"));
    await waitFor(() => expect(resolve).toHaveBeenCalledWith("writer-1", "submit_new_edit"));
    expect(await screen.findByTestId("object-store-prior-notice")).toHaveTextContent(
      "已提交新的编辑，不会自动重放旧批次",
    );
    expect(screen.getByTestId("object-store-prior-item")).toHaveTextContent("已接受当前结果");
    expect(screen.getByTestId("object-store-prior-accept")).toBeDisabled();
    expect(screen.getByTestId("object-store-prior-submit")).toBeDisabled();
    expect(onRefreshStatus).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByTestId("object-store-prior-load"));
    await screen.findByTestId("object-store-prior-item");
    fireEvent.click(screen.getByTestId("object-store-prior-accept"));
    await waitFor(() => expect(resolve).toHaveBeenCalledWith("writer-1", "accept_current"));
    expect(await screen.findByTestId("object-store-prior-notice")).toHaveTextContent(
      "已接受当前结果，旧待办不会自动重放",
    );
  });
});

describe("ObjectStoreRepairPanel", () => {
  it("inspects a song, confirms repair with required space, copies the digest, and never offers a delete action", async () => {
    const writeText = vi.fn(async (_text: string) => undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    const repairInspect = vi.fn(async () => makeRepairInspection());
    const repairConfirm = vi.fn(async () => makeRepairOutcome());
    const adapter = makeAdapter({ repairInspect, repairConfirm });
    const onRefreshStatus = vi.fn();
    render(<ObjectStoreRepairPanel adapter={adapter} onRefreshStatus={onRefreshStatus} />);

    fireEvent.click(screen.getByTestId("object-store-repair-inspect"));
    expect(await screen.findByTestId("object-store-repair-error")).toHaveTextContent(
      "请输入同库歌曲 ID",
    );
    expect(repairInspect).not.toHaveBeenCalled();

    fireEvent.change(screen.getByLabelText("同库歌曲 ID"), { target: { value: "song-1" } });
    fireEvent.click(screen.getByTestId("object-store-repair-inspect"));
    await waitFor(() =>
      expect(repairInspect).toHaveBeenCalledWith({ kind: "song", songId: "song-1" }),
    );

    const inspection = await screen.findByTestId("object-store-repair-inspection");
    expect(inspection).toHaveTextContent("目标：歌曲 song-1");
    expect(inspection).toHaveTextContent(
      "引用：referenced · 远端：missing · 本机：available · 来源可信：是",
    );
    expect(inspection).toHaveTextContent(
      "动作：create_and_publish · 可修复：是 · 需要空间 1.23 KB",
    );
    expect(inspection).toHaveTextContent(
      "库 lib-1 · 代次 2 · 根版本 4 · 长度 1234 · 原因 对象缺失",
    );
    expect(inspection).toHaveTextContent(sampleDigest);
    expect(inspection).toHaveTextContent("objects/aa/bb");
    expect(inspection).toHaveTextContent(
      "定向修复只使用修复权限读取、条件创建和发布新原件；不显示、不请求删除权限",
    );
    expect(screen.queryByRole("button", { name: /删除/ })).not.toBeInTheDocument();
    expect(screen.getByTestId("object-store-repair-confirm")).toBeEnabled();

    fireEvent.click(screen.getByTestId("object-store-repair-confirm"));
    await waitFor(() => expect(repairConfirm).toHaveBeenCalledWith("inspect-1", true));
    const outcome = await screen.findByTestId("object-store-repair-outcome");
    expect(outcome).toHaveTextContent("定向修复已完成");
    expect(outcome).toHaveTextContent("状态 repaired · 已创建新原件 · 根版本 5");
    expect(outcome).toHaveTextContent(sampleDigest);
    fireEvent.click(within(outcome).getByTestId("object-store-copy"));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(sampleDigest));
    expect(within(outcome).getByTestId("object-store-copy")).toHaveTextContent("已复制");
    expect(onRefreshStatus).toHaveBeenCalledTimes(1);
  });

  it("validates digest targets and blocks confirmation on permission loss or unavailable source", async () => {
    const repairInspect = vi
      .fn()
      .mockResolvedValueOnce(
        makeRepairInspection({
          target: { kind: "digest", digest: sampleDigest, byteLen: 1234, reason: "corrupt" },
          permissionLost: true,
          messageKey: "objectStoreSync.repair.permissionLost",
        }),
      )
      .mockResolvedValueOnce(
        makeRepairInspection({
          target: { kind: "digest", digest: sampleDigest, byteLen: 1234, reason: "corrupt" },
          unavailable: true,
          messageKey: "objectStoreSync.repair.unavailable",
        }),
      );
    const repairConfirm = vi.fn(async () => makeRepairOutcome());
    const adapter = makeAdapter({ repairInspect, repairConfirm });
    render(<ObjectStoreRepairPanel adapter={adapter} onRefreshStatus={() => undefined} />);

    fireEvent.click(screen.getByLabelText("完整资源摘要"));
    fireEvent.change(screen.getByLabelText("完整资源摘要（BLAKE3）"), {
      target: { value: "not-hex" },
    });
    fireEvent.click(screen.getByTestId("object-store-repair-inspect"));
    expect(await screen.findByTestId("object-store-repair-error")).toHaveTextContent(
      "请输入 64 位十六进制完整资源摘要",
    );
    expect(repairInspect).not.toHaveBeenCalled();

    fireEvent.change(screen.getByLabelText("完整资源摘要（BLAKE3）"), {
      target: { value: sampleDigest.toUpperCase() },
    });
    fireEvent.change(screen.getByLabelText("字节长度（可选）"), { target: { value: "1234" } });
    fireEvent.change(screen.getByLabelText("异常原因（可选）"), { target: { value: "corrupt" } });
    fireEvent.click(screen.getByTestId("object-store-repair-inspect"));
    await waitFor(() =>
      expect(repairInspect).toHaveBeenCalledWith({
        kind: "digest",
        digest: sampleDigest,
        byteLen: 1234,
        reason: "corrupt",
      }),
    );
    expect(
      await screen.findByText(/修复权限已丢失，操作已停止，未删除任何内容/),
    ).toBeInTheDocument();
    expect(screen.getByTestId("object-store-repair-confirm")).toBeDisabled();

    fireEvent.click(screen.getByTestId("object-store-repair-inspect"));
    expect(
      await screen.findByText(/修复目标或本机来源当前不可用，请稍后重试或改用完整设备/),
    ).toBeInTheDocument();
    expect(screen.getByTestId("object-store-repair-confirm")).toBeDisabled();
    expect(repairConfirm).not.toHaveBeenCalled();
  });
});

describe("ObjectStoreInventoryPanel", () => {
  it("shows space inventory, limitations, and cleans selected or all candidates only after confirmation", async () => {
    const inventoryCleanup = vi.fn(async () => makeCleanupReport());
    const adapter = makeAdapter({
      inventory: async () => makeInventory(),
      inventoryCleanup,
    });
    const onRefreshStatus = vi.fn();
    render(<ObjectStoreInventoryPanel adapter={adapter} onRefreshStatus={onRefreshStatus} />);

    fireEvent.click(screen.getByTestId("object-store-inventory-load"));
    const panel = await screen.findByTestId("object-store-inventory");
    expect(panel).toHaveTextContent("库 lib-1 · 代次 2 · 版本 9 · 发布点 pub-1");
    expect(panel).toHaveTextContent("资源空间 space-1 · 模式 normal");
    expect(panel).toHaveTextContent("有效 3 项 · 3.00 KB");
    expect(panel).toHaveTextContent("受保护 2 项 · 2.00 KB");
    expect(panel).toHaveTextContent("可回收 4 项 · 4.00 KB");
    expect(panel).toHaveTextContent("未知 1 项 · 500 B");
    expect(panel).toHaveTextContent("回收站 1 项 · 100 B");
    expect(panel).toHaveTextContent("待处理冲突 1 项");
    expect(panel).toHaveTextContent("未完成分段：2 个 · 700 B");
    expect(panel).toHaveTextContent("上传预约：持有 1 · 完成 2 · 放弃 1 · 300 B");
    expect(panel).toHaveTextContent(/历史页：\s*2 项 · 800 B/);
    expect(panel).toHaveTextContent(/旧原件：\s*1 项 · 900 B/);
    expect(panel).toHaveTextContent(/探测对象：\s*1 项 · 50 B/);
    expect(panel).toHaveTextContent("桶版本：enabled · 条目 5 项 · 历史版本 1.50 KB");
    expect(panel).toHaveTextContent("物理占用：可见逻辑 8.00 KB");
    expect(panel).toHaveTextContent("总计 10.2 KB · 版本控制 enabled");
    expect(panel).toHaveTextContent("桶版本历史由存储服务统计");
    expect(panel).toHaveTextContent("孤儿对象");
    expect(panel).toHaveTextContent("orphan-1");
    expect(panel).toHaveTextContent("未知对象（不会清理）");
    expect(panel).toHaveTextContent("unknown-1");
    expect(panel).toHaveTextContent("可清理候选");
    expect(panel).toHaveTextContent("candidate-1");
    expect(panel).toHaveTextContent("candidate-2");

    expect(screen.getByTestId("object-store-inventory-clean-selected")).toBeDisabled();
    expect(screen.getByTestId("object-store-inventory-clean-all")).toBeEnabled();
    const checkboxes = within(panel).getAllByRole("checkbox");
    expect(checkboxes).toHaveLength(2);
    const first = checkboxes[0];
    if (!first) throw new Error("expected first cleanup candidate");
    fireEvent.click(first);
    expect(screen.getByTestId("object-store-inventory-clean-selected")).toBeEnabled();
    expect(screen.getByTestId("object-store-inventory-clean-selected")).toHaveTextContent(
      "清理所选（1）",
    );

    const confirm = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValue(true);
    fireEvent.click(screen.getByTestId("object-store-inventory-clean-selected"));
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(inventoryCleanup).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("object-store-inventory-clean-selected"));
    await waitFor(() =>
      expect(inventoryCleanup).toHaveBeenCalledWith(
        "inv-1",
        { kind: "keys", keys: ["candidate-1"] },
        true,
      ),
    );
    const report = await screen.findByTestId("object-store-inventory-report");
    expect(report).toHaveTextContent("空间清理已完成");
    expect(report).toHaveTextContent("任务 task-1 · 已发出删除 1 项 · 待确认 1 项 · 剩余 1 项");
    expect(report).toHaveTextContent("已释放维护权");
    expect(report).toHaveTextContent("candidate-1 · deleted");
    expect(onRefreshStatus).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByTestId("object-store-inventory-clean-all"));
    await waitFor(() =>
      expect(inventoryCleanup).toHaveBeenCalledWith("inv-1", { kind: "all_reclaimable" }, true),
    );
    expect(confirm).toHaveBeenCalledTimes(3);
  });

  it("reports unsupported cleanup explicitly instead of faking success", async () => {
    const inventoryCleanup = vi.fn(async () => makeCleanupReport());
    const adapter = makeAdapter({
      inventory: async () =>
        makeInventory({
          cleanupAvailable: false,
          unsupportedReason: "objectStoreSync.unsupported.coreBindingUnavailable",
        }),
      inventoryCleanup,
    });
    render(<ObjectStoreInventoryPanel adapter={adapter} onRefreshStatus={() => undefined} />);

    fireEvent.click(screen.getByTestId("object-store-inventory-load"));
    const panel = await screen.findByTestId("object-store-inventory");
    expect(await screen.findByTestId("object-store-inventory-unsupported")).toHaveTextContent(
      "安全清理暂不可用",
    );
    expect(screen.getByTestId("object-store-inventory-unsupported")).toHaveTextContent(
      "当前版本尚未装配对象存储传输与维护会话",
    );
    expect(screen.queryByTestId("object-store-inventory-clean-selected")).not.toBeInTheDocument();
    expect(screen.queryByTestId("object-store-inventory-clean-all")).not.toBeInTheDocument();
    const checkboxes = within(panel).getAllByRole("checkbox");
    expect(checkboxes).toHaveLength(2);
    for (const checkbox of checkboxes) expect(checkbox).toBeDisabled();
    expect(inventoryCleanup).not.toHaveBeenCalled();
  });

  it("shows incomplete inventory failures and surfaces backend errors without raw details", async () => {
    const inventory = vi
      .fn()
      .mockResolvedValueOnce(
        makeInventory({
          complete: false,
          failure: { kind: "network", messageKey: "objectStoreSync.failure.network" },
        }),
      )
      .mockRejectedValueOnce(
        Object.assign(new Error("raw-inventory-secret"), {
          code: "permission",
          messageKey: "objectStoreSync.permissionLost",
          retryable: true,
        }),
      );
    const adapter = makeAdapter({ inventory });
    render(<ObjectStoreInventoryPanel adapter={adapter} onRefreshStatus={() => undefined} />);

    fireEvent.click(screen.getByTestId("object-store-inventory-load"));
    expect(await screen.findByTestId("object-store-inventory")).toHaveTextContent("盘点不完整");
    expect(screen.getByTestId("object-store-inventory")).toHaveTextContent("失败：network");

    fireEvent.click(screen.getByTestId("object-store-inventory-load"));
    expect(await screen.findByTestId("object-store-inventory-error")).toHaveTextContent(
      "权限已丢失，操作已停止；没有删除任何内容",
    );
    expect(document.body.textContent).not.toContain("raw-inventory-secret");
  });
});
