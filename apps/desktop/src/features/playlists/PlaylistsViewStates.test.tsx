import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { PlaylistsView } from "./PlaylistsView";
import { Topbar, WorkspaceSearchProvider } from "../../app/shell";

function mockCommand(command: string, value: unknown) {
  // @ts-expect-error -- test-only global declared by src/test/setup.ts
  globalThis.__echoTest.setInvoke(command, value);
}

function renderView(onImport?: () => void) {
  return render(
    <WorkspaceSearchProvider>
      <Topbar title="深夜" settingsOpen={false} onSettings={() => {}} />
      <PlaylistsView
        playlistId="pl-1"
        title="深夜"
        root="root-1"
        existingNames={["深夜"]}
        readOnly={false}
        onImport={onImport}
      />
    </WorkspaceSearchProvider>,
  );
}

const MEMBER = {
  id: "song-1",
  title: "晴天",
  artist: "Echo Unit",
  album: "Velvet",
  durationS: 239,
  favorite: false,
  playCount: 0,
  availability: "available" as const,
  relativePath: "sunny.flac",
};

describe("PlaylistsView loading and selection states", () => {
  it("waits for the initial member read before showing the playlist-specific empty state", async () => {
    let finish!: (value: unknown) => void;
    mockCommand("playlist_members", new Promise((resolve) => (finish = resolve)));
    const onImport = vi.fn();
    renderView(onImport);

    expect(await screen.findByTestId("list-loading")).toBeInTheDocument();
    expect(screen.queryByText("曲库为空")).not.toBeInTheDocument();
    expect(screen.queryByText("这个歌单还没有歌曲")).not.toBeInTheDocument();

    await act(async () => finish([]));
    expect(await screen.findByText("这个歌单还没有歌曲")).toBeInTheDocument();
    expect(screen.queryByTestId("list-loading")).not.toBeInTheDocument();
    expect(screen.queryByText("曲库为空")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "导入歌曲" }));
    expect(onImport).toHaveBeenCalledTimes(1);
  });

  it("shows a retryable member-load error instead of a false empty playlist", async () => {
    mockCommand("playlist_members", new Error("members failed"));
    renderView();

    expect(await screen.findByTestId("list-error")).toHaveTextContent("加载歌单失败，请重试");
    expect(screen.queryByText("这个歌单还没有歌曲")).not.toBeInTheDocument();
    mockCommand("playlist_members", []);
    fireEvent.click(screen.getByRole("button", { name: "重试" }));
    expect(await screen.findByText("这个歌单还没有歌曲")).toBeInTheDocument();
  });

  it("clears the selected set when the playlist search scope changes", async () => {
    mockCommand("playlist_members", [MEMBER]);
    mockCommand("search", { items: [], totalCount: 0, isLast: true, nextCursor: null });
    renderView();
    await screen.findByTestId("song-row-song-1");

    fireEvent.click(screen.getByTestId("selection-mode-button"));
    fireEvent.click(screen.getByTestId("song-select-song-1"));
    expect(screen.getByTestId("song-select-song-1")).toHaveAttribute("aria-pressed", "true");
    fireEvent.change(screen.getByTestId("search-input"), { target: { value: "夜曲" } });

    await screen.findByText("没有找到匹配的音乐");
    fireEvent.click(
      within(screen.getByTestId("list-empty")).getByRole("button", { name: "清除搜索" }),
    );
    expect(await screen.findByTestId("song-select-song-1")).toHaveAttribute(
      "aria-pressed",
      "false",
    );
  });
});
