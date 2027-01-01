import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FILE_OPEN_REQUEST } from "../ipc/ipc-types.generated";
import { App } from "./App";

// SHELL-IMP 用例预设 platform=windows 覆盖自绘窗口控件，WindowControls 会
// 挂载并经 bridge 查询窗口最大化状态；jsdom 没有 Tauri 内部对象，与
// WindowControls.test.tsx 同法在模块边界 mock 掉 window API。
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isMaximized: async () => false,
    listen: async () => () => undefined,
  }),
}));

describe("App shell", () => {
  it("renders the echo shell and shows the first-launch choose-root view when no library is configured", () => {
    render(<App />);
    expect(screen.getByTestId("echo-shell")).toBeInTheDocument();
    // The default library_status mock reports unconfigured, so the shell must
    // show the initialize view — never a working library it doesn't have.
    expect(screen.getByTestId("choose-root")).toBeInTheDocument();
    expect(screen.queryByTestId("sidebar")).not.toBeInTheDocument();
  });

  it("uses a full-width initial layout without reserving a sidebar column", () => {
    render(<App />);
    const container = screen.getByTestId("choose-root");
    expect(screen.getByTestId("echo-shell")).toHaveClass("app-initial");
    expect(container).toHaveClass("workspace-empty");
  });

  it("declares the top inset strip as the window drag region", () => {
    render(<App />);
    // `hiddenTitle: true` leaves no native titlebar to drag the window by, so
    // the shell's first child must be the Tauri drag handle. It is decorative
    // only — hidden from assistive tech, which never loses a control to it.
    const handle = screen.getByTestId("echo-shell").firstElementChild;
    expect(handle).toHaveClass("titlebar-drag");
    expect(handle).toHaveAttribute("data-tauri-drag-region");
    expect(handle).toHaveAttribute("aria-hidden", "true");
  });
});

describe("Library activation without a status event", () => {
  const mocks = (
    globalThis as unknown as {
      __echoTest: { setInvoke: (command: string, value: unknown) => void };
    }
  ).__echoTest;

  it.each(["empty", "songs", "existing"])("opens a %s library after selection", async (kind) => {
    await act(async () => {
      render(<App />);
    });
    mocks.setInvoke("choose_library_root", {
      configured: true,
      readOnly: false,
      activeRoot: "root-1",
    });
    mocks.setInvoke("library_status", {
      configured: true,
      readOnly: false,
      unavailable: false,
      scanning: false,
      activeRoot: "root-1",
    });
    mocks.setInvoke("all_songs", {
      items:
        kind === "empty"
          ? []
          : [
              {
                id: "saved-song",
                title: "已有歌曲",
                artist: "Echo",
                album: "Album",
                durationS: 120,
                favorite: kind === "existing",
                playCount: 0,
                availability: "available",
                relativePath: "song.flac",
              },
            ],
      isLast: true,
      nextCursor: null,
    });
    mocks.setInvoke(
      "playlists",
      kind === "existing" ? [{ id: "saved-list", name: "原有歌单", memberCount: 1 }] : [],
    );

    fireEvent.click(screen.getByRole("button", { name: "选择音乐库目录" }));
    expect(await screen.findByTestId("workspace")).toBeInTheDocument();
    expect(invoke).toHaveBeenCalledWith("restore_playback_session", {});
    expect(screen.queryByTestId("choose-root")).not.toBeInTheDocument();
    expect(screen.getByTestId("echo-shell")).not.toHaveClass("app-initial");
    if (kind === "empty") expect(await screen.findByText("曲库为空")).toBeInTheDocument();
    else expect(await screen.findByText("已有歌曲")).toBeInTheDocument();
    if (kind === "existing") expect(await screen.findByText("原有歌单")).toBeInTheDocument();
  });

  it("keeps selection available after cancellation", async () => {
    await act(async () => {
      render(<App />);
    });
    mocks.setInvoke("choose_library_root", null);
    fireEvent.click(screen.getByRole("button", { name: "选择音乐库目录" }));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "选择音乐库目录" })).toBeEnabled(),
    );
    expect(screen.queryByTestId("workspace")).not.toBeInTheDocument();
  });

  it("allows retry if the post-activation status query fails", async () => {
    await act(async () => {
      render(<App />);
    });
    const call = vi.mocked(invoke);
    mocks.setInvoke("choose_library_root", {
      configured: true,
      readOnly: false,
      activeRoot: "root-1",
    });
    // Reject the refresh, after the picker has successfully returned.
    call.mockResolvedValueOnce({ configured: true, readOnly: false, activeRoot: "root-1" });
    call.mockResolvedValueOnce("empty");
    call.mockRejectedValueOnce(new Error("status unavailable"));
    fireEvent.click(screen.getByRole("button", { name: "选择音乐库目录" }));
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "选择音乐库目录" })).toBeEnabled();
  });
});

describe("File-open playback", () => {
  it("does not drain the startup queue after the subscribing view unmounts", async () => {
    const nativeListen = vi.mocked(listen);
    const register = nativeListen.getMockImplementation()!;
    const unlisten = vi.fn();
    let finish!: () => void;
    const pending = new Promise<void>((resolve) => {
      finish = resolve;
    });
    nativeListen.mockImplementation(async (event, handler) => {
      if (event !== FILE_OPEN_REQUEST) return register(event, handler);
      await pending;
      return unlisten;
    });
    vi.mocked(invoke).mockClear();

    try {
      const view = render(<App />);
      expect(nativeListen).toHaveBeenCalledWith(FILE_OPEN_REQUEST, expect.any(Function));
      view.unmount();
      finish();
      await waitFor(() => expect(unlisten).toHaveBeenCalledOnce());
      expect(invoke).not.toHaveBeenCalledWith("file_open_frontend_ready", {});
    } finally {
      nativeListen.mockImplementation(register);
    }
  });

  it("signals frontend readiness after the listener registers, then still plays drained paths", async () => {
    render(<App />);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("file_open_frontend_ready", {}));
    // The ready signal must not swallow the playback contract: paths drained
    // after cold start are still consumed by the listener that just registered.
    const callbacks = (
      globalThis as unknown as {
        __echoTest: { emit: (event: string, payload: unknown) => void };
      }
    ).__echoTest;
    callbacks.emit(FILE_OPEN_REQUEST, ["/tmp/drained.flac"]);
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("play_opened_files", {
        paths: ["/tmp/drained.flac"],
      }),
    );
  });

  it("plays every drained path in one batch after cold start", async () => {
    render(<App />);
    await waitFor(() =>
      expect((invoke as unknown as { mock: { calls: unknown[][] } }).mock.calls).toContainEqual([
        "library_status",
        {},
      ]),
    );

    const callbacks = (
      globalThis as unknown as {
        __echoTest: { emit: (event: string, payload: unknown) => void };
      }
    ).__echoTest;
    callbacks.emit(FILE_OPEN_REQUEST, ["/tmp/first.flac", "/tmp/second.flac"]);

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("play_opened_files", {
        paths: ["/tmp/first.flac", "/tmp/second.flac"],
      });
    });
    // One event must produce exactly one batch command — the old per-path
    // loop rebuilt the queue twice and silently dropped the first file. The
    // invoke mock is shared across cases, so assert no per-path split rather
    // than a global call count.
    expect(invoke).not.toHaveBeenCalledWith("play_opened_files", {
      paths: ["/tmp/first.flac"],
    });
    expect(invoke).not.toHaveBeenCalledWith("play_opened_files", {
      paths: ["/tmp/second.flac"],
    });
  });

  it("never URL-decodes a payload that already contains a literal %20", async () => {
    // The shell decodes the OS `file://` URL exactly once
    // (normalize-os-file-open-paths). A filename may legitimately contain a
    // literal `%20`, so the frontend must pass the payload through verbatim —
    // a second decode here would corrupt such names.
    render(<App />);
    await waitFor(() =>
      expect((invoke as unknown as { mock: { calls: unknown[][] } }).mock.calls).toContainEqual([
        "library_status",
        {},
      ]),
    );

    const callbacks = (
      globalThis as unknown as {
        __echoTest: { emit: (event: string, payload: unknown) => void };
      }
    ).__echoTest;
    callbacks.emit(FILE_OPEN_REQUEST, ["/tmp/My%20Mix.flac"]);

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("play_opened_files", {
        paths: ["/tmp/My%20Mix.flac"],
      });
    });
    expect(invoke).not.toHaveBeenCalledWith("play_opened_files", {
      paths: ["/tmp/My Mix.flac"],
    });
  });

  it("mounts the window file-drop overlay and follows shell drop state", async () => {
    render(<App />);
    const callbacks = (
      globalThis as unknown as {
        __echoTest: { emit: (event: string, payload: unknown) => void };
      }
    ).__echoTest;
    expect(screen.queryByRole("status", { name: "松手即播放" })).not.toBeInTheDocument();
    await act(async () => {
      callbacks.emit("app://file-drop-state", { active: true });
    });
    expect(screen.getByRole("status", { name: "松手即播放" })).toBeInTheDocument();
    await act(async () => {
      callbacks.emit("app://file-drop-state", { active: false });
    });
    expect(screen.queryByRole("status", { name: "松手即播放" })).not.toBeInTheDocument();
  });
});
describe("Sync opt-in guard", () => {
  const mocks = (
    globalThis as unknown as {
      __echoTest: { setInvoke: (command: string, value: unknown) => void };
    }
  ).__echoTest;

  // Windows 同时挂载自绘窗口控件，覆盖设置按钮的安全区。
  beforeEach(() => {
    document.documentElement.dataset.platform = "windows";
  });
  afterEach(() => {
    delete document.documentElement.dataset.platform;
  });

  it("keeps sync inoperable until the user enables it in settings", async () => {
    mocks.setInvoke("sync_status", {
      enabled: false,
      role: "none",
      state: "disabled",
      sessionId: 0,
      eventSequence: 0,
      catalogChanged: false,
      libraryId: null,
      address: null,
      lastError: null,
      pendingChanges: 0,
      pendingUploads: 0,
      pendingDownloads: 0,
      uploadedBytes: 0,
      totalUploadBytes: 0,
      downloadedBytes: 0,
      totalDownloadBytes: 0,
      mediaReady: false,
    });
    mocks.setInvoke("local_lan_addresses", ["192.168.1.10"]);
    mocks.setInvoke("get_close_behavior", "exit");
    await act(async () => {
      render(<App />);
    });
    mocks.setInvoke("choose_library_root", {
      configured: true,
      readOnly: false,
      activeRoot: "root-1",
    });
    mocks.setInvoke("library_status", {
      configured: true,
      readOnly: false,
      unavailable: false,
      scanning: false,
      activeRoot: "root-1",
    });
    mocks.setInvoke("all_songs", { items: [], isLast: true, nextCursor: null });
    mocks.setInvoke("playlists", []);

    fireEvent.click(screen.getByRole("button", { name: "选择音乐库目录" }));
    expect(await screen.findByTestId("workspace")).toBeInTheDocument();

    expect(screen.queryByTestId("sidebar")).toBeInTheDocument();

    // 同步入口住在 设置 → 同步 → 局域网同步详情。未启用时它必须是只读状态：
    // 状态显示「已关闭」，且没有可用的同步操作。
    fireEvent.click(screen.getByTestId("topbar-settings"));
    fireEvent.click(await screen.findByRole("tab", { name: "同步" }));
    fireEvent.click(screen.getByTestId("sync-card-lan"));
    expect(await screen.findByTestId("lan-sync-state")).toHaveTextContent("已关闭");
    expect(screen.queryByTestId("lan-sync-now")).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /立即同步|暂停同步|继续同步/ }),
    ).not.toBeInTheDocument();
  });
});

describe("Library directory views", () => {
  const mocks = (
    globalThis as unknown as {
      __echoTest: { setInvoke: (command: string, value: unknown) => void };
    }
  ).__echoTest;

  const artistEntry = {
    kind: "artist",
    artistKey: "alice",
    artist: "Alice",
    name: "Alice",
    songCount: 2,
    coverKey: null,
    hasCustomCover: false,
  };
  const albumEntry = {
    kind: "album",
    artistKey: "alice",
    albumKey: "first album",
    artist: "Alice",
    name: "First album",
    songCount: 2,
    coverKey: null,
    hasCustomCover: false,
  };

  // 歌手 and 专辑 render the same component at the same tree position, so its
  // state survives the switch unless the view identity resets it. The reported
  // bug was exactly that: 歌手's cards stayed on screen under 专辑 chrome. This
  // guards the wiring end to end (the sidebar click, the kind the shell passes,
  // and the directory's own reset).
  it("shows 专辑's own entries after switching from 歌手", async () => {
    await act(async () => {
      render(<App />);
    });
    mocks.setInvoke("choose_library_root", {
      configured: true,
      readOnly: false,
      activeRoot: "root-1",
    });
    mocks.setInvoke("library_status", {
      configured: true,
      readOnly: false,
      unavailable: false,
      scanning: false,
      activeRoot: "root-1",
    });
    mocks.setInvoke("all_songs", { items: [], isLast: true, nextCursor: null });
    mocks.setInvoke("playlists", []);
    mocks.setInvoke("library_counts", {
      all: 0,
      recent: 0,
      favorites: 0,
      artists: 0,
      albums: 0,
    });
    let entries: unknown = [artistEntry];
    // The test hook hands the handler no arguments, so the fixture is swapped
    // between the two views instead of being keyed by the requested kind.
    mocks.setInvoke("catalog_collections", () => entries);

    fireEvent.click(screen.getByRole("button", { name: "选择音乐库目录" }));
    await screen.findByTestId("workspace");

    fireEvent.click(screen.getByRole("button", { name: /^歌手/ }));
    await screen.findByRole("button", { name: "打开歌手 Alice" });

    entries = [albumEntry];
    fireEvent.click(screen.getByRole("button", { name: /^专辑/ }));
    // Match on the entry, not on the chrome prefix: the aria-label is built
    // from the CURRENT kind (`打开${title} ${name}`), so a stale artist card
    // is relabelled 打开专辑 Alice the moment the view switches — asserting
    // on "打开歌手 …" would pass with the bug still present.
    expect(screen.queryByRole("button", { name: /打开.*Alice/ })).not.toBeInTheDocument();
    await screen.findByRole("button", { name: "打开专辑 First album" });
  });
});

/**
 * Issue #118 — 歌曲列表里的歌手/专辑链接直达聚合详情。
 *
 * The shell half of the feature: a link in a list row records the source view,
 * switches the workspace to the matching directory and hands the group key over
 * as a one-shot target; the detail's back entry restores the source view.
 */
describe("Collection navigation links (issue #118)", () => {
  const mocks = (
    globalThis as unknown as {
      __echoTest: { setInvoke: (command: string, value: unknown) => void };
    }
  ).__echoTest;

  const SONG = {
    id: "song-1",
    title: "晴天",
    artist: "周杰伦",
    album: "叶惠美",
    artistKey: "周杰伦",
    albumKey: "叶惠美",
    durationS: 239,
    favorite: false,
    playCount: 0,
    availability: "available" as const,
    relativePath: "jay/qingtian.flac",
  };
  const ARTIST = {
    kind: "artist",
    artistKey: "周杰伦",
    artist: "周杰伦",
    name: "周杰伦",
    songCount: 1,
    coverKey: null,
    hasCustomCover: false,
  };

  async function activateLibrary() {
    await act(async () => {
      render(<App />);
    });
    mocks.setInvoke("choose_library_root", {
      configured: true,
      readOnly: false,
      activeRoot: "root-1",
    });
    mocks.setInvoke("library_status", {
      configured: true,
      readOnly: false,
      unavailable: false,
      scanning: false,
      activeRoot: "root-1",
    });
    mocks.setInvoke("all_songs", { items: [SONG], isLast: true, nextCursor: null });
    mocks.setInvoke("playlists", []);
    mocks.setInvoke("library_counts", {
      all: 1,
      recent: 1,
      favorites: 1,
      artists: 1,
      albums: 1,
    });
    mocks.setInvoke("catalog_collections", [ARTIST]);
    mocks.setInvoke("catalog_collection_songs", [SONG]);
    fireEvent.click(screen.getByRole("button", { name: "选择音乐库目录" }));
    await screen.findByTestId("workspace");
  }

  it("opens the artist detail from a list-row link and returns to the source view", async () => {
    await activateLibrary();
    await screen.findByText("晴天");
    expect(screen.getByTestId("library-workspace")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "打开歌手 周杰伦" }));

    // The workspace is the artist directory, already inside 周杰伦's detail:
    // the directory grid never paints, and the back entry names the source view.
    expect(await screen.findByRole("button", { name: "返回全部歌曲" })).toBeInTheDocument();
    const directory = screen.getByTestId("artist-directory");
    expect(directory.querySelector(".collection-open")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "返回全部歌曲" }));

    // Back on the source view (全部歌曲), not on the artist directory.
    expect(await screen.findByTestId("library-workspace")).toBeInTheDocument();
    expect(screen.getByTestId("view-title")).toHaveTextContent("全部歌曲");
  });

  it("does not reopen the jumped-to group after returning to the directory", async () => {
    await activateLibrary();
    await screen.findByText("晴天");

    fireEvent.click(screen.getByRole("button", { name: "打开歌手 周杰伦" }));
    fireEvent.click(await screen.findByRole("button", { name: "返回全部歌曲" }));
    await screen.findByTestId("library-workspace");

    // The directory is now the user's own browsing state: the consumed target
    // must not pull the detail open again.
    fireEvent.click(screen.getByRole("button", { name: /^歌手/ }));
    expect(await screen.findByRole("button", { name: "打开歌手 周杰伦" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^返回/ })).not.toBeInTheDocument();
  });
});

/**
 * SHELL-IMP shared library-toolbar import.
 *
 * The import entry is shell-owned and rendered inside every routed library
 * toolbar, including 歌单/歌手/专辑 views and collection details.
 */
describe("共享资料库工具区导入与顶栏设置入口 (SHELL-IMP)", () => {
  const mocks = (
    globalThis as unknown as {
      __echoTest: { setInvoke: (command: string, value: unknown) => void };
    }
  ).__echoTest;

  // Windows 同时挂载自绘窗口控件，覆盖顶栏右侧安全区场景。
  beforeEach(() => {
    document.documentElement.dataset.platform = "windows";
  });
  afterEach(() => {
    delete document.documentElement.dataset.platform;
  });

  const SONG = {
    id: "saved-song",
    title: "已有歌曲",
    artist: "Echo",
    album: "Album",
    durationS: 120,
    favorite: false,
    playCount: 0,
    availability: "available" as const,
    relativePath: "song.flac",
  };
  const PLAYLIST = { id: "pl-1", name: "通勤", memberCount: 1, coverKey: "cv1-list" };
  const ARTIST = {
    kind: "artist",
    artistKey: "alice",
    artist: "Alice",
    name: "Alice",
    songCount: 1,
    coverKey: null,
    hasCustomCover: false,
  };

  async function activateLibrary(readOnly = false) {
    await act(async () => {
      render(<App />);
    });
    mocks.setInvoke("choose_library_root", {
      configured: true,
      readOnly,
      activeRoot: "root-1",
    });
    mocks.setInvoke("library_status", {
      configured: true,
      readOnly,
      unavailable: false,
      scanning: false,
      activeRoot: "root-1",
    });
    mocks.setInvoke("all_songs", { items: [SONG], isLast: true, nextCursor: null });
    mocks.setInvoke("playlists", [PLAYLIST]);
    mocks.setInvoke("library_counts", {
      all: 1,
      recent: 1,
      favorites: 0,
      artists: 1,
      albums: 0,
    });
    mocks.setInvoke("catalog_collections", [ARTIST]);
    mocks.setInvoke("catalog_collection_songs", [SONG]);
    mocks.setInvoke("playlist_members", [SONG]);
    fireEvent.click(screen.getByRole("button", { name: "选择音乐库目录" }));
    await screen.findByTestId("workspace");
  }

  it("keeps the import entry in the shared library toolbar under the playlist view", async () => {
    await activateLibrary();
    await screen.findByText("已有歌曲");
    expect(screen.getByTestId("import-button")).toBeInTheDocument();

    // The sidebar's playlist items carry `role="listitem"` (they live in a
    // `role="list"`); they are not queryable by button role, so click through
    // the name text's parent button.
    const playlistName = await screen.findByText("通勤");
    const playlistButton = playlistName.closest("button")!;
    // The sidebar card is a 128 px surface: it asks for the list tier, never
    // the original.
    expect(playlistButton.querySelector("img")?.getAttribute("src")).toBe(
      "cover://cv1-list?s=list",
    );
    fireEvent.click(playlistButton);
    await screen.findByTestId("playlist-view");
    expect(screen.getByTestId("import-button")).toBeInTheDocument();
  });

  it("keeps the import entry in the shared library toolbar under the artist directory", async () => {
    await activateLibrary();
    await screen.findByText("已有歌曲");
    expect(screen.getByTestId("import-button")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /^歌手/ }));
    await screen.findByRole("button", { name: "打开歌手 Alice" });
    expect(screen.getByTestId("import-button")).toBeInTheDocument();
  });

  it("disables the shared import entry for a read-only library", async () => {
    await activateLibrary(true);
    await screen.findByText("已有歌曲");
    expect(screen.getByTestId("topbar-settings")).toBeInTheDocument();
    expect(screen.getByTestId("import-button")).toBeDisabled();
    expect(screen.getByTestId("import-button")).toHaveAttribute("title", "当前音乐库为只读状态");
  });

  it("uses one App-owned workspace topbar with only search and settings actions", async () => {
    await activateLibrary();
    await screen.findByText("已有歌曲");
    const workspace = screen.getByTestId("workspace");
    const topbar = screen.getByTestId("workspace-topbar");
    expect(workspace.firstElementChild).toBe(topbar);
    const searchInput = screen.getByTestId("search-input");
    const settingsButton = screen.getByTestId("topbar-settings");
    expect(topbar).toContainElement(searchInput);
    expect(topbar).toContainElement(settingsButton);
    expect(settingsButton).toHaveAccessibleName("设置");
    expect(topbar.querySelectorAll("kbd")).toHaveLength(0);
    expect(topbar.querySelector('[data-testid="import-button"]')).toBeNull();
    expect(
      Array.from(topbar.querySelectorAll("button")).map((button) =>
        button.getAttribute("data-testid"),
      ),
    ).toEqual(["sidebar-toggle", "topbar-settings"]);
    expect(
      searchInput.compareDocumentPosition(settingsButton) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it("renders import inside the current library toolbar instead of the topbar or brand", async () => {
    await activateLibrary();
    await screen.findByText("已有歌曲");
    const importButton = screen.getByTestId("import-button");
    expect(importButton.closest(".library-tools")).not.toBeNull();
    expect(importButton.closest(".topbar")).toBeNull();
    expect(importButton.closest(".brand-area")).toBeNull();
    expect(screen.getByTestId("brand-area").querySelectorAll("button")).toHaveLength(0);
  });
});
