import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { bridge } from "../../bridge";
import type { NormalizationSnapshotDto } from "../../ipc/ipc-types.generated";
import { NormalizationControls } from "./NormalizationControls";
import { normalizationStore } from "./normalizationStore";

vi.mock("../../bridge", () => ({ bridge: { call: vi.fn() } }));
const call = vi.mocked(bridge.call);

function snapshot(patch: Partial<NormalizationSnapshotDto> = {}): NormalizationSnapshotDto {
  return {
    preference: { schemaVersion: 1, enabled: false, mode: "track", preampDb: 0 },
    runtime: { gainDb: 0, status: "disabled", reason: null },
    ...patch,
  };
}

function enabledSnapshot(patch: Partial<NormalizationSnapshotDto> = {}): NormalizationSnapshotDto {
  return snapshot({
    preference: { schemaVersion: 1, enabled: true, mode: "track", preampDb: 0 },
    runtime: { gainDb: -2.4, status: "applied", reason: null },
    ...patch,
  });
}

function renderWith(initial: NormalizationSnapshotDto) {
  call.mockResolvedValue(initial);
  render(<NormalizationControls />);
}

function switchButton(): HTMLButtonElement {
  return screen.getByRole("switch", { name: "启用音量归一化" });
}

beforeEach(() => {
  normalizationStore.reset();
  call.mockReset();
});

describe("loudness normalization controls", () => {
  it("renders one independent settings group with bounded controls and honest scope", async () => {
    renderWith(snapshot());

    const group = screen.getByTestId("normalization-controls");
    expect(group).toHaveClass("group-card", "normalization-settings");
    expect(group).toHaveAttribute("aria-labelledby", "normalization-title");
    await waitFor(() => expect(switchButton()).toHaveAttribute("aria-checked", "false"));
    expect(switchButton()).toHaveAttribute("role", "switch");
    expect(screen.getByRole("combobox", { name: "归一化依据" })).toHaveValue("track");
    expect(screen.getAllByRole("option").map((option) => option.textContent)).toEqual([
      "单曲",
      "专辑",
    ]);
    const preamp = screen.getByRole("slider", { name: "归一化前置增益" });
    expect(preamp).toHaveAttribute("min", "-12");
    expect(preamp).toHaveAttribute("max", "12");
    expect(preamp).toHaveAttribute("step", "0.5");
    expect(screen.getByTestId("normalization-status")).toHaveTextContent("已关闭");
    expect(group).toHaveTextContent("sample-peak");
    expect(group).not.toHaveTextContent("提升音质");
    expect(group).not.toHaveTextContent("恢复动态");
  });

  it("disables every editor while the authoritative preference is loading", () => {
    call.mockReturnValueOnce(new Promise(() => undefined));
    render(<NormalizationControls />);

    expect(switchButton()).toBeDisabled();
    expect(screen.getByRole("combobox", { name: "归一化依据" })).toBeDisabled();
    expect(screen.getByRole("slider", { name: "归一化前置增益" })).toBeDisabled();
    expect(screen.getByTestId("normalization-controls")).toHaveAttribute("aria-busy", "true");
    expect(screen.getByTestId("normalization-status")).toHaveTextContent("正在读取偏好");
  });

  it("enabling publishes a typed preference and shows the applied status", async () => {
    const enabled = enabledSnapshot();
    renderWith(snapshot());
    await screen.findByTestId("normalization-status");
    call.mockResolvedValueOnce(enabled);

    fireEvent.click(switchButton());

    await waitFor(() => expect(switchButton()).toHaveAttribute("aria-checked", "true"));
    expect(screen.getByTestId("normalization-status")).toHaveTextContent("按文件内标签");
    expect(screen.getByTestId("normalization-status")).toHaveTextContent("-2.4 dB");
    expect(call).toHaveBeenCalledWith("set_loudness_normalization", {
      preference: { schemaVersion: 1, enabled: true, mode: "track", preampDb: 0 },
    });
  });

  it("changes mode and preamp through the same preference document", async () => {
    renderWith(snapshot());
    await screen.findByTestId("normalization-status");
    call.mockResolvedValueOnce(
      snapshot({
        preference: { schemaVersion: 1, enabled: false, mode: "album", preampDb: 0 },
      }),
    );
    fireEvent.change(screen.getByRole("combobox", { name: "归一化依据" }), {
      target: { value: "album" },
    });
    await waitFor(() =>
      expect(screen.getByRole("combobox", { name: "归一化依据" })).toHaveValue("album"),
    );
    expect(call).toHaveBeenCalledWith("set_loudness_normalization", {
      preference: expect.objectContaining({ mode: "album" }),
    });

    call.mockResolvedValueOnce(
      snapshot({
        preference: { schemaVersion: 1, enabled: false, mode: "album", preampDb: 1.5 },
      }),
    );
    fireEvent.change(screen.getByRole("slider", { name: "归一化前置增益" }), {
      target: { value: "1.5" },
    });
    await waitFor(() =>
      expect(call).toHaveBeenCalledWith("set_loudness_normalization", {
        preference: { schemaVersion: 1, enabled: false, mode: "album", preampDb: 1.5 },
      }),
    );
    expect(screen.getByRole("slider", { name: "归一化前置增益" })).toHaveValue("1.5");
  });

  it("explains missing tags without claiming measurement", async () => {
    renderWith(enabledSnapshot({ runtime: { gainDb: 0, status: "noTags", reason: null } }));

    await waitFor(() =>
      expect(screen.getByTestId("normalization-status")).toHaveTextContent("无可用响度标签"),
    );
    expect(screen.getByTestId("normalization-status")).toHaveTextContent("不调整音量");
  });

  it("shows the effective gain when peak protection clamped the request", async () => {
    renderWith(
      enabledSnapshot({ runtime: { gainDb: 0.1, status: "clampedByPeak", reason: null } }),
    );

    await waitFor(() =>
      expect(screen.getByTestId("normalization-status")).toHaveTextContent("削波"),
    );
    expect(screen.getByTestId("normalization-status")).toHaveTextContent("0.1 dB");
  });

  it("shows the safety-cap explanation when tags have no peak information", async () => {
    renderWith(enabledSnapshot({ runtime: { gainDb: 4.5, status: "limitedByCap", reason: null } }));

    await waitFor(() =>
      expect(screen.getByTestId("normalization-status")).toHaveTextContent("标签无峰值信息"),
    );
    expect(screen.getByTestId("normalization-status")).toHaveTextContent("峰值保护");
  });

  it("reports recovery without exposing private details and can reread the preference", async () => {
    renderWith(snapshot({ recoveryReason: "private storage detail" }));
    await waitFor(() =>
      expect(screen.getByTestId("normalization-status")).toHaveTextContent("恢复为关闭"),
    );
    expect(screen.getByTestId("normalization-status")).toHaveClass("normalization-recovery");
    expect(screen.queryByText("private storage detail")).not.toBeInTheDocument();

    call.mockResolvedValueOnce(snapshot());
    fireEvent.click(screen.getByRole("button", { name: "重试" }));
    await waitFor(() =>
      expect(screen.getByTestId("normalization-status")).toHaveTextContent("已关闭"),
    );
    expect(screen.queryByText("private storage detail")).not.toBeInTheDocument();
  });

  it("keeps editors disabled after read failure and retries with GET", async () => {
    call.mockRejectedValueOnce(new Error("offline"));
    render(<NormalizationControls />);
    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent("读取音量归一化偏好失败"),
    );
    expect(switchButton()).toBeDisabled();
    expect(screen.getByRole("combobox", { name: "归一化依据" })).toBeDisabled();
    expect(screen.getByRole("slider", { name: "归一化前置增益" })).toBeDisabled();
    expect(screen.queryByTestId("normalization-status")).not.toBeInTheDocument();

    call.mockResolvedValueOnce(snapshot());
    fireEvent.click(screen.getByRole("button", { name: "重试" }));
    await waitFor(() =>
      expect(screen.getByTestId("normalization-status")).toHaveTextContent("已关闭"),
    );
    expect(
      call.mock.calls.filter(([command]) => command === "get_loudness_normalization"),
    ).toHaveLength(2);
  });

  it("keeps the confirmed value after save failure and retries the same typed payload", async () => {
    renderWith(snapshot());
    await screen.findByTestId("normalization-status");
    call.mockRejectedValueOnce(new Error("read only"));
    fireEvent.click(switchButton());

    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("未能保存偏好"));
    expect(switchButton()).toHaveAttribute("aria-checked", "false");

    call.mockResolvedValueOnce(enabledSnapshot());
    fireEvent.click(screen.getByRole("button", { name: "重试" }));
    await waitFor(() => expect(switchButton()).toHaveAttribute("aria-checked", "true"));

    const writes = call.mock.calls.filter(([command]) => command === "set_loudness_normalization");
    expect(writes).toHaveLength(2);
    expect(writes[0]).toEqual(writes[1]);
  });
});
