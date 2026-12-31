import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ToastView } from "./ToastView";
import { notify, toastStore } from "./toast";

describe("ToastView", () => {
  beforeEach(() => {
    toastStore.dismiss();
    vi.useFakeTimers();
  });

  afterEach(() => {
    act(() => toastStore.dismiss());
    vi.useRealTimers();
  });

  it("uses a polite status with the prototype host and dismisses after its lifetime", () => {
    render(<ToastView />);
    act(() => notify("已加入播放队列"));

    expect(screen.getByRole("status")).toHaveClass("toast");
    expect(screen.getByRole("status").parentElement).toHaveClass("toast-wrap");
    expect(screen.getByText("已加入播放队列")).toHaveClass("toast-text");

    act(() => vi.advanceTimersByTime(3199));
    expect(screen.getByRole("status")).toBeInTheDocument();
    act(() => vi.advanceTimersByTime(1));
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
  });

  it("announces errors as alerts", () => {
    render(<ToastView />);
    act(() => notify({ message: "不支持播放该文件", error: true }));

    const toast = screen.getByRole("alert");
    expect(toast).toHaveClass("toast", "is-error");
    expect(toast).toHaveAttribute("aria-live", "assertive");
    expect(toast).toHaveTextContent("不支持播放该文件");
  });

  it("pauses an action toast while focused and activates its action", () => {
    const onAction = vi.fn();
    render(<ToastView />);
    act(() => notify({ message: "已删除歌曲", actionLabel: "撤销", onAction, autoDismissMs: 100 }));

    const action = screen.getByRole("button", { name: "撤销" });
    fireEvent.focus(action);
    act(() => vi.advanceTimersByTime(150));
    expect(action).toBeInTheDocument();

    fireEvent.blur(action);
    act(() => vi.advanceTimersByTime(100));
    expect(screen.queryByRole("status")).not.toBeInTheDocument();

    act(() => notify({ message: "已删除歌曲", actionLabel: "撤销", onAction }));
    fireEvent.click(screen.getByRole("button", { name: "撤销" }));
    expect(onAction).toHaveBeenCalledOnce();
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
  });
});
