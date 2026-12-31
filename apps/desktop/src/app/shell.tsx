import {
  createContext,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";

import { Icon } from "./Icon";
import { subscribeSearchFocus } from "./searchFocus";

export interface ShellNav {
  readonly sidebarOpen: boolean;
  readonly onToggleSidebar: () => void;
}

const ShellNavContext = createContext<ShellNav | null>(null);

export const ShellNavProvider = ShellNavContext.Provider;

function useShellNav(): ShellNav {
  const nav = useContext(ShellNavContext);
  if (!nav) {
    throw new Error("useShellNav must be used inside the app shell");
  }
  return nav;
}

function useOptionalShellNav(): ShellNav | null {
  return useContext(ShellNavContext);
}

interface WorkspaceSearch {
  readonly value: string;
  readonly setValue: (value: string) => void;
}

const WorkspaceSearchContext = createContext<WorkspaceSearch | null>(null);

export function WorkspaceSearchProvider({ children }: { readonly children: ReactNode }) {
  const [value, setValue] = useState("");
  const search = useMemo(() => ({ value, setValue }), [value]);
  return (
    <WorkspaceSearchContext.Provider value={search}>{children}</WorkspaceSearchContext.Provider>
  );
}

/** Standalone view tests retain a local search state; App supplies one shared input. */
export function useWorkspaceSearch(): WorkspaceSearch {
  const shared = useContext(WorkspaceSearchContext);
  const [value, setValue] = useState("");
  return shared ?? { value, setValue };
}

export function SidebarToggle() {
  const { sidebarOpen, onToggleSidebar } = useShellNav();
  return (
    <button
      type="button"
      className="icon-btn sidebar-toggle"
      aria-label={sidebarOpen ? "收起侧边栏" : "展开侧边栏"}
      title={sidebarOpen ? "收起侧边栏" : "展开侧边栏"}
      aria-expanded={sidebarOpen}
      aria-controls="app-sidebar"
      onClick={onToggleSidebar}
      data-testid="sidebar-toggle"
    >
      <Icon className="sidebar-closed-icon" name="sidebar" />
      <Icon className="sidebar-open-icon" name="menu" />
    </button>
  );
}

export function Topbar({
  title,
  settingsOpen,
  onSettings,
}: {
  readonly title: string;
  readonly settingsOpen: boolean;
  readonly onSettings: () => void;
}) {
  const nav = useOptionalShellNav();
  const search = useWorkspaceSearch();
  const inputRef = useRef<HTMLInputElement>(null);
  useEffect(
    () =>
      subscribeSearchFocus(() => {
        inputRef.current?.focus();
        inputRef.current?.select();
      }),
    [],
  );
  const directory = title === "歌手" || title === "专辑";
  const label = title === "歌手" ? "搜索歌手" : title === "专辑" ? "搜索专辑或歌手" : "搜索歌曲";
  const placeholder = directory ? label : "搜索歌曲、艺人或专辑";

  return (
    <header className="topbar" data-od-id="workspace-topbar" data-testid="workspace-topbar">
      {nav ? <SidebarToggle /> : null}
      <div className="crumb">
        <strong>音乐库</strong>
        <span className="sep" aria-hidden="true">
          /
        </span>
        <span id="topbar-title">{title}</span>
      </div>
      <label className="search header-search" data-testid="search-field">
        <Icon name="search" />
        <input
          ref={inputRef}
          type="search"
          placeholder={placeholder}
          aria-label={label}
          autoComplete="off"
          value={search.value}
          onChange={(event) => search.setValue(event.target.value)}
          data-testid="search-input"
        />
        {search.value ? (
          <button
            type="button"
            className="search-clear-x"
            aria-label="清除搜索"
            onClick={() => {
              search.setValue("");
              inputRef.current?.focus();
            }}
          >
            <Icon name="close" />
          </button>
        ) : null}
      </label>
      <button
        type="button"
        className="icon-btn"
        id="topbar-settings"
        aria-label="设置"
        title="设置"
        aria-haspopup="dialog"
        aria-expanded={settingsOpen}
        onClick={onSettings}
        data-testid="topbar-settings"
      >
        <Icon name="settingsNut" />
      </button>
    </header>
  );
}

export function LibraryImportButton({
  importing,
  readOnly,
  onImport,
}: {
  readonly importing: boolean;
  readonly readOnly: boolean;
  readonly onImport: () => void;
}) {
  return (
    <button
      type="button"
      className="tool-button import-button"
      aria-label="导入"
      title={readOnly ? "当前音乐库为只读状态" : "导入音乐文件"}
      aria-busy={importing}
      disabled={importing || readOnly}
      onClick={onImport}
      data-testid="import-button"
    >
      <Icon name="import" />
      <span>{importing ? "正在导入…" : "导入"}</span>
    </button>
  );
}
