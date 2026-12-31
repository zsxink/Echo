import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import axe from "axe-core";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";

import { ConfirmationDialog } from "./ConfirmationDialog";

function Host({ onConfirm = () => undefined }: { readonly onConfirm?: () => void }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button type="button" onClick={() => setOpen(true)}>
        删除歌曲
      </button>
      {open ? (
        <ConfirmationDialog
          title="删除歌曲？"
          description="歌曲会移至回收站。"
          confirmLabel="移至回收站"
          onConfirm={onConfirm}
          onCancel={() => setOpen(false)}
        />
      ) : null}
    </>
  );
}

describe("ConfirmationDialog", () => {
  it("focuses cancel, names the alert dialog and traps Tab", async () => {
    render(<Host />);
    const trigger = screen.getByRole("button", { name: "删除歌曲" });
    trigger.focus();
    fireEvent.click(trigger);

    const dialog = await screen.findByRole("alertdialog", { name: "删除歌曲？" });
    expect(dialog).toHaveAccessibleDescription("歌曲会移至回收站。");
    expect(dialog).toHaveClass("confirm-panel", "modal-pop");
    const cancel = screen.getByRole("button", { name: "取消" });
    await waitFor(() => expect(cancel).toHaveFocus());
    expect(trigger).toHaveAttribute("inert", "");

    fireEvent.keyDown(cancel, { key: "Tab", shiftKey: true });
    expect(screen.getByRole("button", { name: "移至回收站" })).toHaveFocus();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    await waitFor(() => expect(trigger).toHaveFocus());
    expect(trigger).not.toHaveAttribute("inert");
  });

  it("keeps the confirm action available", async () => {
    const onConfirm = vi.fn();
    render(<Host onConfirm={onConfirm} />);
    fireEvent.click(screen.getByRole("button", { name: "删除歌曲" }));
    fireEvent.click(await screen.findByRole("button", { name: "移至回收站" }));
    expect(onConfirm).toHaveBeenCalledOnce();
  });

  it("passes axe without critical or serious violations", async () => {
    const { container } = render(<Host />);
    fireEvent.click(screen.getByRole("button", { name: "删除歌曲" }));
    await screen.findByRole("alertdialog", { name: "删除歌曲？" });
    const results = await axe.run(container, { resultTypes: ["violations"] });
    const violations = results.violations.filter(
      (violation) => violation.impact === "critical" || violation.impact === "serious",
    );
    expect(violations.map((violation) => violation.id)).toEqual([]);
  });
});
