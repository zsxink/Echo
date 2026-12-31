/**
 * Task 10.8 — read-only song detail + reveal + delete confirm/undo/forward-error.
 *
 * Acceptance: the detail shows only a relative path (never absolute); reveal
 * never fabricates success; delete shows a real confirmation and a 10-second
 * undo; a cancel or a failed delete never produces a fake-deleted state.
 *
 * Task 10.6 — "下一首播放" and "加入播放队列": the menu distinguishes play-next
 * (insert after current) from enqueue (append), bound to the SongId that opened
 * the menu.
 *
 * The 撤销 affordance is the prototype's toast (`.toast` + `.toast-action`), so
 * the shell's `<ToastView />` is rendered alongside the menu — exactly as the
 * real app does with one global toast.
 */

import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";

import type { SongView } from "../../ipc/ipc-types.generated";
import { SongMenu } from "./SongMenu";
import { useMenuTrigger } from "./menuTrigger";
import { CollectionNavigationProvider } from "./collectionNavigation";
import { ToastView } from "../../app/ToastView";

function makeSong(overrides: Partial<SongView> = {}): SongView {
  return {
    id: "song-1",
    title: "Lacquer Love",
    artist: "Echo Unit",
    album: "Velvet",
    durationS: 210,
    favorite: false,
    playCount: 3,
    availability: "available",
    relativePath: "Artists/Echo Unit/Lacquer Love.flac",
    ...overrides,
  };
}

function renderMenu(song: SongView, overrides: Partial<Parameters<typeof SongMenu>[0]> = {}) {
  return render(
    <>
      <SongMenu
        song={song}
        root=""
        readOnly={false}
        onClose={overrides.onClose ?? vi.fn()}
        onPlay={overrides.onPlay ?? vi.fn()}
        onPlayNext={overrides.onPlayNext}
        onEnqueue={overrides.onEnqueue}
        onFavorite={overrides.onFavorite ?? vi.fn()}
        onRefresh={overrides.onRefresh ?? vi.fn()}
      />
      <ToastView />
    </>,
  );
}

describe("SongMenu task 10.8", () => {
  it("shows only a relative path in the read-only detail — never an absolute path", () => {
    const song = makeSong({ relativePath: "Artists/Echo Unit/Lacquer Love.flac" });
    renderMenu(song);
    fireEvent.click(screen.getByText("显示歌曲详情"));

    const relative = screen.getByTestId("detail-relative-path");
    expect(relative).toHaveTextContent("Artists/Echo Unit/Lacquer Love.flac");
    // No absolute path component leaks into the dialog.
    expect(screen.queryByText(/^\/Users\//)).toBeNull();
    expect(screen.queryByText(/^C:/)).toBeNull();
  });

  it("keeps a reveal failure visible inside the open song detail", async () => {
    renderMenu(makeSong());
    fireEvent.click(screen.getByText("显示歌曲详情"));
    const dialog = screen.getByRole("dialog", { name: "歌曲详情" });

    fireEvent.click(screen.getByRole("button", { name: "打开本地目录" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("无法定位该文件");
    expect(dialog).toBeInTheDocument();
    expect(dialog).toHaveTextContent("无法定位该文件");
  });

  it("renders the menu thumbnail through the list tier", async () => {
    // @ts-expect-error -- test-only global declared by src/test/setup.ts
    globalThis.__echoTest.setInvoke("song_cover_keys", { "song-1": "cv1-menu" });
    renderMenu(makeSong());
    await waitFor(() =>
      expect(
        screen.getByTestId("song-menu").querySelector(".menu-song img")?.getAttribute("src"),
      ).toBe("cover://cv1-menu?s=list"),
    );
  });

  it("opens a real delete confirmation and never marks deleted before a confirm is chosen", () => {
    const onRefresh = vi.fn();
    renderMenu(makeSong(), { onRefresh });
    fireEvent.click(screen.getByText("删除"));
    // Confirmation is shown; the song is NOT deleted yet.
    expect(screen.getByText("删除「Lacquer Love」？")).toBeInTheDocument();
    expect(screen.getByText("歌曲会移至回收站。你仍可立即撤销本次操作。")).toBeInTheDocument();
    expect(onRefresh).not.toHaveBeenCalled();
    // The menu is replaced by the confirmation, as the prototype does.
    expect(screen.queryByRole("menu", { name: "歌曲操作菜单" })).not.toBeInTheDocument();
    expect(screen.queryByTestId("toast")).not.toBeInTheDocument();
  });

  it("dispatches delete and shows the 10-second undo affordance on success", async () => {
    // @ts-expect-error test hook
    globalThis.__echoTest.setInvoke("delete_song", "op-123");
    const onRefresh = vi.fn();
    renderMenu(makeSong(), { onRefresh });

    fireEvent.click(screen.getByText("删除"));
    fireEvent.click(screen.getByText("移至回收站"));

    const toast = await screen.findByTestId("toast");
    expect(toast).toBeInTheDocument();
    expect(screen.getByText(/10 秒内可撤销/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "撤销" })).toBeInTheDocument();
    expect(onRefresh).toHaveBeenCalled();
  });

  it("auto-dismisses the restored toast after clicking undo", async () => {
    // @ts-expect-error test hook
    globalThis.__echoTest.setInvoke("delete_song", "op-123");
    // @ts-expect-error test hook
    globalThis.__echoTest.setInvoke("undo_delete", undefined);
    renderMenu(makeSong());

    fireEvent.click(screen.getByText("删除"));
    fireEvent.click(screen.getByText("移至回收站"));
    const undo = await screen.findByRole("button", { name: "撤销" });

    // A real browser focuses the action button on click. This is the state
    // that previously leaked into the replacement toast and stopped its timer.
    fireEvent.focus(undo);
    vi.useFakeTimers();
    try {
      fireEvent.click(undo);
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
      });

      expect(screen.getByText("已恢复「Lacquer Love」")).toBeInTheDocument();
      expect(screen.getByTestId("toast")).toBeInTheDocument();

      await act(async () => {
        await vi.advanceTimersByTimeAsync(3200);
      });
      expect(screen.queryByText("已恢复「Lacquer Love」")).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows an error and keeps the song when delete fails — no fake deletion", async () => {
    renderMenu(makeSong());
    // No mock → the delete command rejects (setup default) → error path.
    fireEvent.click(screen.getByText("删除"));
    fireEvent.click(screen.getByText("移至回收站"));

    expect(await screen.findByText("删除失败，请重试")).toBeInTheDocument();
    // No undo affordance appears for a failed delete.
    expect(screen.queryByTestId("toast")).not.toBeInTheDocument();
  });

  it("cancelling the confirmation leaves the song untouched", () => {
    const onRefresh = vi.fn();
    renderMenu(makeSong(), { onRefresh });
    fireEvent.click(screen.getByText("删除"));
    fireEvent.click(screen.getByText("取消"));
    expect(onRefresh).not.toHaveBeenCalled();
    expect(screen.queryByTestId("toast")).not.toBeInTheDocument();
  });
});

describe("SongMenu task 10.6", () => {
  it("next-play dispatches onPlayNext (not onPlay)", () => {
    const onPlay = vi.fn();
    const onPlayNext = vi.fn();
    const onEnqueue = vi.fn();
    renderMenu(makeSong(), { onPlay, onPlayNext, onEnqueue });

    fireEvent.click(screen.getByText("下一首播放"));
    expect(onPlayNext).toHaveBeenCalledTimes(1);
    expect(onPlay).not.toHaveBeenCalled();
  });

  it("enqueue appends to the queue via onEnqueue", () => {
    const onPlay = vi.fn();
    const onEnqueue = vi.fn();
    renderMenu(makeSong(), { onPlay, onEnqueue });

    fireEvent.click(screen.getByText("加入播放队列"));
    expect(onEnqueue).toHaveBeenCalledTimes(1);
    expect(onPlay).not.toHaveBeenCalled();
  });

  it("both queue actions are disabled when no handler is wired", () => {
    renderMenu(makeSong());
    expect(screen.getByText("下一首播放")).toBeDisabled();
    expect(screen.getByText("加入播放队列")).toBeDisabled();
  });
});

/**
 * fix-queue-trigger-toggle — 歌曲操作 opens a popover that is a sibling of the
 * table, so the entry point has to be passed in explicitly. Without it, pressing
 * 歌曲操作 again read as an outside press: the menu closed and the same gesture's
 * click re-opened it, which is issue #33.
 *
 * The fixture drives the real `useMenuTrigger` over the real row anatomy
 * (`<tr data-song-id>` holding `button.song-more`), so these tests also pin the
 * hook's part of the contract — the trigger is the **control**, resolved live
 * from the id, never the row element.
 */
describe("SongMenu trigger control (fix-queue-trigger-toggle)", () => {
  function RowWithMenu({ onClose, onPlay }: { onClose: () => void; onPlay: () => void }) {
    const trigger = useMenuTrigger();
    // A second press on the same entry point must close the menu, so the host
    // carries the toggle the real views carry (LibraryWorkspace/PlaylistsView/
    // CollectionDirectory). Without it the same gesture would re-open the menu.
    const [open, setOpen] = useState(false);
    return (
      <div>
        <table>
          <tbody>
            <tr data-song-id="song-1" data-testid="trigger-row">
              <td>
                <button
                  type="button"
                  className="row-action song-more"
                  data-testid="trigger-button"
                  onClick={() => {
                    trigger.record("song-1", true);
                    setOpen((v) => !v);
                  }}
                >
                  歌曲操作
                </button>
              </td>
              <td data-testid="row-body">行体</td>
            </tr>
          </tbody>
        </table>
        {open ? (
          <SongMenu
            song={makeSong()}
            root=""
            readOnly={false}
            triggerRef={trigger.triggerRef}
            onClose={() => {
              setOpen(false);
              onClose();
            }}
            onPlay={onPlay}
            onFavorite={vi.fn()}
            onRefresh={vi.fn()}
          />
        ) : null}
      </div>
    );
  }

  /** Open the menu the way a user does, and prove it opened. */
  function openMenu() {
    const button = screen.getByTestId("trigger-button");
    fireEvent.pointerDown(button);
    fireEvent.click(button);
    expect(screen.getByTestId("song-menu")).toBeInTheDocument();
  }

  it("closes on a second press of the control that opened it", () => {
    const onClose = vi.fn();
    const onPlay = vi.fn();
    render(<RowWithMenu onClose={onClose} onPlay={onPlay} />);
    openMenu();

    // The gesture the `.song-more` button makes: pointerdown then click. The
    // control counts as interior, so the stack does not dismiss — the click's
    // toggle is what closes it, and the menu must be gone afterwards.
    const button = screen.getByTestId("trigger-button");
    fireEvent.pointerDown(button);
    fireEvent.click(button);

    expect(screen.queryByTestId("song-menu")).not.toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();
    // The row's own click handler still steps aside for its controls, so the
    // second press does not start playback either.
    expect(onPlay).not.toHaveBeenCalled();
  });

  it("still dismisses on a press on the rest of the row", () => {
    // Only the control is interior. The rest of the row is a different gesture
    // from the prototype's, and nothing toggles it — it must dismiss outright
    // rather than look inert.
    const onClose = vi.fn();
    render(<RowWithMenu onClose={onClose} onPlay={vi.fn()} />);
    openMenu();

    fireEvent.pointerDown(screen.getByTestId("row-body"));

    expect(onClose).toHaveBeenCalled();
    expect(screen.queryByTestId("song-menu")).not.toBeInTheDocument();
  });

  it("still closes on a press outside both the panel and the row", () => {
    const onClose = vi.fn();
    render(<RowWithMenu onClose={onClose} onPlay={vi.fn()} />);
    openMenu();

    fireEvent.pointerDown(document.body);
    // Both dismissal paths run for one press — the stack's own listener and the
    // component's `dismissable` one — which is pre-existing and harmless because
    // `onClose` is idempotent.
    expect(onClose).toHaveBeenCalled();
  });

  it("suspends dismissal while the delete confirmation owns the screen", () => {
    const onClose = vi.fn();
    render(<RowWithMenu onClose={onClose} onPlay={vi.fn()} />);
    openMenu();
    fireEvent.click(screen.getByRole("menuitem", { name: "删除" }));
    expect(screen.queryByTestId("song-menu")).not.toBeInTheDocument();

    onClose.mockClear();
    fireEvent.pointerDown(document.body);

    // The confirm dialog is a higher layer this component owns; the press lands
    // on it rather than dismissing the menu underneath.
    expect(onClose).not.toHaveBeenCalled();
  });
});

/**
 * Issue #118 — the 歌曲详情 dialog carries the same artist/album links as the
 * list rows, but it sits above the menu in the overlay stack. A link has to
 * close both layers before the shell switches views, otherwise the new view
 * opens underneath two overlays.
 */
describe("SongMenu song-detail links (issue #118)", () => {
  /** A host that really unmounts the menu on close, like every real view does. */
  function MenuHost({
    song,
    openArtist,
    openAlbum,
    onClose,
  }: {
    song: SongView;
    openArtist: (key: string) => void;
    openAlbum: (key: string) => void;
    onClose: () => void;
  }) {
    const [open, setOpen] = useState(true);
    return (
      <CollectionNavigationProvider openArtist={openArtist} openAlbum={openAlbum}>
        {open ? (
          <SongMenu
            song={song}
            root=""
            readOnly={false}
            onClose={() => {
              setOpen(false);
              onClose();
            }}
            onPlay={vi.fn()}
            onFavorite={vi.fn()}
            onRefresh={vi.fn()}
          />
        ) : null}
      </CollectionNavigationProvider>
    );
  }

  function renderDetail(
    song: SongView,
    onClose: () => void = vi.fn(),
  ): { openArtist: ReturnType<typeof vi.fn>; openAlbum: ReturnType<typeof vi.fn> } {
    const openArtist = vi.fn();
    const openAlbum = vi.fn();
    render(
      <MenuHost song={song} openArtist={openArtist} openAlbum={openAlbum} onClose={onClose} />,
    );
    fireEvent.click(screen.getByText("显示歌曲详情"));
    return { openArtist, openAlbum };
  }

  it("closes the detail and the menu before navigating from the artist link", () => {
    const onClose = vi.fn();
    const { openArtist } = renderDetail(
      makeSong({ artistKey: "Echo Unit", albumKey: "Velvet" }),
      onClose,
    );

    fireEvent.click(screen.getByRole("button", { name: "打开歌手 Echo Unit" }));

    expect(openArtist).toHaveBeenCalledWith("Echo Unit");
    // Both layers are gone: the dialog and the menu it was opened from.
    expect(screen.queryByRole("dialog", { name: "歌曲详情" })).not.toBeInTheDocument();
    expect(screen.queryByTestId("song-menu")).not.toBeInTheDocument();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("closes the detail and the menu before navigating from the album link", () => {
    const onClose = vi.fn();
    const { openAlbum } = renderDetail(
      makeSong({ artistKey: "Echo Unit", albumKey: "Velvet" }),
      onClose,
    );

    fireEvent.click(screen.getByRole("button", { name: "打开专辑 Velvet" }));

    expect(openAlbum).toHaveBeenCalledWith("Velvet");
    expect(screen.queryByRole("dialog", { name: "歌曲详情" })).not.toBeInTheDocument();
    expect(screen.queryByTestId("song-menu")).not.toBeInTheDocument();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("keeps the detail plain text when the read model has no keys", () => {
    renderDetail(makeSong({ artist: undefined, album: undefined }));

    expect(screen.queryByRole("button", { name: /打开歌手/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /打开专辑/ })).toBeNull();
    // 未知艺人 / — are the detail's existing placeholders. Scope to the dialog:
    // the menu behind it shows the same placeholder.
    const dialog = screen.getByRole("dialog", { name: "歌曲详情" });
    expect(dialog).toHaveTextContent("未知艺人");
    expect(dialog).toHaveTextContent("—");
  });
});
