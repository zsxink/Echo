/**
 * Application shell (task 10.3 / 10.4).
 *
 * Reproduces the prototype's frame (`docs/prototype/echo-desktop-player.html`)
 * element for element:
 *
 *   div.app
 *     aside.sidebar  品牌区 / 音乐库导航 / 歌单导航 / 应用工具区
 *     button.sidebar-scrim
 *     section.workspace        ← shared `header.topbar` + routed
 *                                `main.content` in this column
 *     设置 (`.settings-dialog`) is rendered here as a floating layer of the
 *     workspace, exactly where the prototype puts it. It is `position: fixed;
 *     inset: 0`, so it covers the whole window from that position.
 *     footer.playerbar
 *     section.now-playing-popover  (ImmersivePlayer)
 *     section#queue-panel.dock-panel (QueuePanel)
 *     div.toast
 *
 * It never claims a working library it may not have: it reads a library-status
 * snapshot and renders the workspace / read-only / unavailable / first-launch
 * states accordingly.
 *
 * Settings lives in the shared workspace topbar. Import is shared by every
 * routed library toolbar and stays disabled for a read-only library.
 *
 * There is deliberately **no** sync control in this shell. The prototype has no
 * `.sync-button` markup either, and sync's UI lives in 设置 → 同步
 * (`LanSyncSettings`); a shell-level sync button would duplicate that entry.
 *
 * Navigation and overlay/focus behaviour are orchestrated by `useAppShell`.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import { bridge, reportBridgeFailure, subscribeScoped } from "../bridge";
import { MENU_ACTION_EVENT } from "../ipc/ipc-types.generated";
import { useImport } from "../features/import";
import { ChooseRootView } from "../features/workspace/ChooseRootView";
import { LibraryStatusView } from "../features/workspace/LibraryStatusView";
import type { LibraryCountView } from "../features/library/libraryCounts";
import { useLibraryCounts } from "../features/library/libraryCounts";
import { invalidateLibrary } from "../features/library/libraryInvalidation";
import type { LibraryViewKind } from "../features/library/types";
import { coverClass } from "../features/library/coverClass";
import { LibraryWorkspace } from "../features/library/LibraryWorkspace";
import { ScanReportDialog } from "../features/library/ScanReportDialog";
import { CollectionDirectory } from "../features/library/CollectionDirectory";
import { CollectionNavigationProvider } from "../features/library";
import { PlaylistCreateDialog } from "../features/playlists/PlaylistNameDialog";
import { PlaylistsView } from "../features/playlists/PlaylistsView";
import { SettingsView } from "../features/settings/SettingsView";
import { AppearanceProvider, type ResolvedAppearance } from "../features/settings/appearance";
import { PlayerBar } from "../features/player/PlayerBar";
import { ImmersivePlayer } from "../features/player/ImmersivePlayer";
import { QueuePanel } from "../features/player/QueuePanel";
import { Icon } from "./Icon";
import { LibraryImportButton, ShellNavProvider, Topbar, WorkspaceSearchProvider } from "./shell";
import { WindowControls } from "./WindowControls";
import { EffectsPanel } from "../features/player";
import { ToastView } from "./ToastView";
import { notify } from "./toast";
import { FileDropOverlay } from "./FileDropOverlay";
import { useAppShell } from "./useAppShell";
import { invalidateCovers } from "./coverArt";
import { requestSearchFocus } from "./searchFocus";
import { error as logError } from "../logging/log";
import {
  FILE_OPEN_REQUEST,
  type FileOpenRequest,
  type ScanIssueDto,
} from "../ipc/ipc-types.generated";

/** The view kinds the shell's `selectView` accepts (kept in sync with
 * `features/library/types.ts`); menu `view:*` payloads are filtered by it. */
const LIBRARY_VIEW_KINDS: readonly string[] = [
  "all",
  "recent",
  "favorites",
  "artists",
  "albums",
  "playlist",
];

function isLibraryViewKind(view: string): view is LibraryViewKind {
  return LIBRARY_VIEW_KINDS.includes(view);
}

/** The user-facing title of a library view (the same labels the sidebar uses). */
function libraryViewTitle(view: LibraryViewKind, playlistName: string | null): string {
  switch (view) {
    case "playlist":
      return playlistName ?? "歌单";
    case "recent":
      return "最近添加";
    case "favorites":
      return "喜欢的音乐";
    case "artists":
      return "歌手";
    case "albums":
      return "专辑";
    case "all":
      return "全部歌曲";
  }
}

export function App({ initialAppearance }: { readonly initialAppearance?: ResolvedAppearance }) {
  return (
    <AppearanceProvider initialAppearance={initialAppearance}>
      <AppContent />
    </AppearanceProvider>
  );
}

function AppContent() {
  const [scanIssues, setScanIssues] = useState<readonly ScanIssueDto[]>([]);
  const {
    status,
    libraryView,
    activePlaylistId,
    playlists,
    reloadPlaylists,
    selectView,
    collectionTarget,
    collectionSource,
    openCollection,
    consumeCollectionTarget,
    returnToSource,
    nav,
    sidebarRef,
    sidebarOpen,
    closeSidebar,
    playlistNameOpen,
    setPlaylistNameOpen,
    settingsOpen,
    setSettingsOpen,
  } = useAppShell();
  // 菜单动作处理器只需要这三个状态切片（原始值 + 稳定的 refresh），避免
  // 整个 status 对象身份变化导致订阅反复重建。
  const { activeRoot, scanning, refresh: statusRefresh } = status;
  // The import action is shell-owned and shared by every library toolbar.
  const { importing, runImport, renderImportDialog } = useImport({
    libraryRoot: status.activeRoot,
    onImportCommitted: reloadPlaylists,
  });
  // The queue popover and its trigger are siblings, so the panel cannot reach the
  // button through its own container. Sharing one ref lets the panel count the
  // button as part of its interior — a second press closes it instead of
  // closing and immediately re-opening it.
  const queueTriggerRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    const preventDefaultContextMenu = (event: Event) => event.preventDefault();
    document.addEventListener("contextmenu", preventDefaultContextMenu);
    return () => document.removeEventListener("contextmenu", preventDefaultContextMenu);
  }, []);

  // Finder / file-manager opens AND window file drops are desktop-owned
  // playback requests, never imports. The shell filters and batches them into
  // one `app://file-open-request` event; a single command builds one queue in
  // platform order (issue #117). Registering here also covers paths drained
  // after cold start.
  useEffect(() => {
    // Native queues startup requests until the live listener can consume them.
    const signalReady = () => bridge.fireAndForget("file_open_frontend_ready");
    return subscribeScoped<FileOpenRequest>(
      FILE_OPEN_REQUEST,
      (paths) => {
        // Each element is a DECODED absolute filesystem path: the shell's
        // `open_targets` already converted the OS `file://` URL and decoded
        // percent-encoding exactly once (normalize-os-file-open-paths), and
        // native drag-drop paths arrive as decoded `PathBuf`s from wry. Do NOT
        // URL-decode here — a filename may legitimately contain a literal
        // `%20`, and a second decode would corrupt it. Display names are now
        // resolved by the command layer from the final path segment, verbatim.
        // One event = one batch = one queue: calling a single-file command per
        // path used to rebuild the queue N times and leave only the last file.
        if (paths.length === 0) return;
        bridge.fireAndForget("play_opened_files", { paths });
      },
      (error) => {
        // Preserve the native fallback so a failed registration cannot leave
        // the process-wide pre-ready queue permanently stuck.
        signalReady();
        reportBridgeFailure("file_open_frontend_ready", error);
      },
      signalReady,
    );
  }, []);

  // macOS 应用菜单（issue #73）通过 `menu://action` 下发的前端动作。播放类
  // 菜单命令由壳层直接进入播放权威通道（与托盘/状态项同一条），不经这里；
  // 这里只承接需要 React 状态或既有流程的动作，全部转调既有入口。
  useEffect(() => {
    // 选择资料库目录…：与设置页同一"已配置后切换目录"语义，另加封面失效——
    // 新根可能把相同 SongId 指向不同文件，缓存封面不得跨根存活。
    const runChooseRoot = async () => {
      try {
        const result = await bridge.call("choose_library_root");
        if (result === null) return; // 取消选择器是无操作，不解释为成功
        invalidateCovers();
        await statusRefresh();
      } catch (error: unknown) {
        reportBridgeFailure("choose_library_root", error);
      }
    };
    // 重新扫描资料库：与设置页「重新扫描」同一序列。
    const runRescan = async () => {
      if (!activeRoot || scanning) return;
      try {
        const snapshot = await bridge.call("start_scan", { root: activeRoot });
        invalidateCovers();
        invalidateLibrary();
        await statusRefresh();
        setScanIssues(snapshot.issues);
      } catch (error: unknown) {
        reportBridgeFailure("start_scan", error);
      }
    };
    return subscribeScoped<{ action: string }>(
      MENU_ACTION_EVENT,
      ({ action }) => {
        if (action.startsWith("view:")) {
          const view = action.slice("view:".length);
          if (isLibraryViewKind(view)) selectView(view);
          return;
        }
        switch (action) {
          case "import":
            if (status.readOnly) {
              notify({ message: "当前音乐库为只读状态，无法导入音乐", error: true });
            } else {
              void runImport();
            }
            break;
          case "settings":
            setSettingsOpen(true);
            break;
          case "search":
            // 设置浮层是模态焦点陷阱；打开时不把焦点抢回其背后的搜索框。
            if (!settingsOpen) requestSearchFocus();
            break;
          case "choose_library_root":
            void runChooseRoot();
            break;
          case "rescan":
            void runRescan();
            break;
          default:
            break;
        }
      },
      () => logError("菜单事件订阅失败", "menu-action"),
    );
  }, [
    selectView,
    runImport,
    setSettingsOpen,
    settingsOpen,
    activeRoot,
    scanning,
    status.readOnly,
    statusRefresh,
  ]);

  const activePlaylist = playlists.find((playlist) => playlist.id === activePlaylistId) ?? null;
  const [collectionTitle, setCollectionTitle] = useState<string | null>(null);
  useEffect(() => setCollectionTitle(null), [libraryView, activePlaylistId]);
  const viewTitle = libraryViewTitle(libraryView, activePlaylist?.name ?? null);
  // The detail's back entry names the view the link jump came from, so
  // “返回” never leaves the user guessing which view will appear.
  const sourceTitle = collectionSource
    ? libraryViewTitle(
        collectionSource.view,
        playlists.find((playlist) => playlist.id === collectionSource.playlistId)?.name ?? null,
      )
    : null;
  const returnLabel = sourceTitle ? `返回${sourceTitle}` : undefined;
  const openArtist = useCallback(
    (artistKey: string) => openCollection({ kind: "artist", artistKey }),
    [openCollection],
  );
  const openAlbum = useCallback(
    (albumKey: string) => openCollection({ kind: "album", albumKey }),
    [openCollection],
  );

  const navItem = (
    view: LibraryViewKind,
    label: string,
    icon: string,
    countView?: LibraryCountView,
  ) => (
    <button
      type="button"
      className={`nav-item${libraryView === view && activePlaylistId === null ? " active" : ""}`}
      aria-current={libraryView === view && activePlaylistId === null ? "page" : undefined}
      onClick={() => selectView(view)}
    >
      <Icon name={icon} />
      {label}
      {countView ? <LibraryNavCount view={countView} /> : null}
    </button>
  );

  const importButton = (
    <LibraryImportButton
      importing={importing}
      readOnly={status.readOnly}
      onImport={() => void runImport()}
    />
  );

  return (
    <WorkspaceSearchProvider>
      <ShellNavProvider value={nav}>
        <CollectionNavigationProvider openArtist={openArtist} openAlbum={openAlbum}>
          <div
            className={`app${status.configured ? "" : " app-initial"}`}
            id="app-shell"
            data-testid="echo-shell"
          >
            {/* macOS overlay titlebar drag handle — see `.titlebar-drag` in
            app-extras.css. `tauri.conf.json` sets `titleBarStyle: "Overlay"` +
            `hiddenTitle: true`, so no native titlebar drags the window and the
            top `--titlebar-inset` strip (28px in the WebView, 0px in a plain
            browser preview) must declare itself draggable instead. */}
            <div className="titlebar-drag" data-tauri-drag-region aria-hidden="true" />

            {/* Windows caption buttons (issue #76): `decorations: false` leaves no
            native — □ ×, so the shell draws them in the top-right safe-area
            strip. Renders nothing on macOS/Linux/web. */}
            <WindowControls />

            {status.configured ? (
              <>
                <aside
                  id="app-sidebar"
                  className="sidebar"
                  data-testid="sidebar"
                  aria-label="音乐库导航"
                  ref={sidebarRef}
                >
                  <div className="brand-area" data-testid="brand-area">
                    <div className="brand" aria-label="Echo，本地音乐播放器">
                      <span className="brand-mark" aria-hidden="true">
                        <Icon name="note" />
                      </span>
                      <span className="brand-name">Echo</span>
                    </div>
                  </div>

                  <nav className="nav-group" aria-label="主导航">
                    <span className="nav-label">音乐库</span>
                    {navItem("all", "全部歌曲", "library", "all")}
                    {navItem("recent", "最近添加", "recent", "recent")}
                    {navItem("favorites", "喜欢的音乐", "heart", "favorites")}
                    {navItem("artists", "歌手", "artist", "artists")}
                    {navItem("albums", "专辑", "album", "albums")}
                  </nav>

                  <nav className="nav-group playlist-navigation" aria-label="歌单">
                    <div className="nav-section-head">
                      <span className="nav-label">歌单</span>
                      <button
                        type="button"
                        className="playlist-create"
                        aria-label="添加歌单"
                        title="添加歌单"
                        disabled={status.readOnly || !status.activeRoot || status.unavailable}
                        onClick={() => setPlaylistNameOpen(true)}
                        data-testid="create-playlist"
                      >
                        <Icon name="plus" />
                      </button>
                    </div>
                    <div className="playlist-list" role="list">
                      {playlists.map((playlist) => (
                        <button
                          key={playlist.id}
                          type="button"
                          role="listitem"
                          className={`nav-item playlist-item${
                            libraryView === "playlist" && activePlaylistId === playlist.id
                              ? " active"
                              : ""
                          }`}
                          aria-current={
                            libraryView === "playlist" && activePlaylistId === playlist.id
                              ? "page"
                              : undefined
                          }
                          onClick={() => selectView("playlist", playlist.id)}
                        >
                          <span
                            className={`cover playlist-cover ${coverClass(playlist.id)}${playlist.coverKey ? " has-image" : ""}`}
                            aria-hidden="true"
                          >
                            {playlist.coverKey ? (
                              <img
                                loading="lazy"
                                decoding="async"
                                src={bridge.assetUrl(playlist.coverKey, "list")}
                                alt=""
                              />
                            ) : null}
                          </span>
                          <span className="playlist-name">{playlist.name}</span>
                          {/* `memberCount` is authoritative from the backend — no
                          need to open the playlist to know its size. */}
                          <span className="nav-count" data-testid={`playlist-count-${playlist.id}`}>
                            {playlist.memberCount}
                          </span>
                        </button>
                      ))}
                    </div>
                  </nav>
                </aside>

                <button
                  type="button"
                  className="sidebar-scrim"
                  aria-label="关闭侧边栏"
                  hidden={!sidebarOpen}
                  onClick={() => closeSidebar()}
                  data-testid="sidebar-mask"
                />

                <section className="workspace" data-testid="workspace">
                  <Topbar
                    title={collectionTitle ?? viewTitle}
                    settingsOpen={settingsOpen}
                    onSettings={() => setSettingsOpen(true)}
                  />
                  {status.unavailable ? (
                    <LibraryStatusView status={status} />
                  ) : libraryView === "playlist" && activePlaylistId ? (
                    <PlaylistsView
                      playlistId={activePlaylistId}
                      title={viewTitle}
                      coverKey={
                        playlists.find((playlist) => playlist.id === activePlaylistId)?.coverKey
                      }
                      automaticCoverKey={
                        playlists.find((playlist) => playlist.id === activePlaylistId)
                          ?.automaticCoverKey
                      }
                      hasCustomCover={
                        playlists.find((playlist) => playlist.id === activePlaylistId)
                          ?.hasCustomCover
                      }
                      root={status.activeRoot ?? ""}
                      existingNames={playlists.map((playlist) => playlist.name)}
                      readOnly={status.readOnly}
                      onDeleted={() => {
                        selectView("all");
                        reloadPlaylists();
                      }}
                      onLibraryChanged={reloadPlaylists}
                      importAction={importButton}
                      onImport={() => void runImport()}
                    />
                  ) : libraryView === "artists" || libraryView === "albums" ? (
                    <CollectionDirectory
                      kind={libraryView === "artists" ? "artist" : "album"}
                      root={status.activeRoot ?? ""}
                      readOnly={status.readOnly}
                      onLibraryChanged={reloadPlaylists}
                      target={collectionTarget}
                      onTargetConsumed={consumeCollectionTarget}
                      onReturnToSource={collectionSource ? returnToSource : undefined}
                      returnLabel={returnLabel}
                      importAction={importButton}
                      onImport={() => void runImport()}
                      onTitleChange={setCollectionTitle}
                    />
                  ) : (
                    <LibraryWorkspace
                      view={libraryView}
                      title={viewTitle}
                      root={status.activeRoot ?? ""}
                      readOnly={status.readOnly}
                      onLibraryChanged={reloadPlaylists}
                      importAction={importButton}
                      onImport={() => void runImport()}
                    />
                  )}

                  {settingsOpen ? <SettingsView onClose={() => setSettingsOpen(false)} /> : null}
                  {renderImportDialog()}
                </section>
              </>
            ) : (
              <ChooseRootView onActivated={status.refresh} />
            )}

            <ImmersivePlayer />

            <QueuePanel triggerRef={queueTriggerRef} />
            <EffectsPanel />

            <PlayerBar root={status.activeRoot ?? undefined} queueTriggerRef={queueTriggerRef} />

            <ToastView />
            <FileDropOverlay />
            {scanIssues.length > 0 ? (
              <ScanReportDialog issues={scanIssues} onClose={() => setScanIssues([])} />
            ) : null}

            {playlistNameOpen ? (
              <PlaylistCreateDialog
                existingNames={playlists.map((playlist) => playlist.name)}
                root={status.activeRoot}
                onClose={() => setPlaylistNameOpen(false)}
                onCreated={(_name, createdId) => {
                  setPlaylistNameOpen(false);
                  reloadPlaylists();
                  if (createdId) selectView("playlist", createdId);
                }}
              />
            ) : null}
          </div>
        </CollectionNavigationProvider>
      </ShellNavProvider>
    </WorkspaceSearchProvider>
  );
}

/**
 * 音乐库导航计数. The prototype prints sample counts; Echo prints only a number
 * the backend has actually counted, and never blanks a known number while a
 * re-count is in flight (`docs/interface-terminology.md`: 原型模拟业务状态不作为实现).
 */
function LibraryNavCount({ view }: { view: LibraryCountView }) {
  const counts = useLibraryCounts();
  const count = counts[view];
  return count === null ? null : (
    <span className="nav-count" data-testid={`nav-count-${view}`}>
      {count}
    </span>
  );
}
