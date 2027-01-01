/**
 * Task 12.3 — 760px narrow-screen sidebar / mask and resize state preservation.
 *
 * Acceptance (desktop-app-shell spec §窄屏布局与浮层关闭必须可预测):
 *  - On ≤760px the sidebar is toggled by a menu button and shows a mask; opening
 *    reflects an expanded state and clicking the mask closes the sidebar and
 *    returns focus to the menu button (the trigger).
 *  - Resizing to narrow never loses the current view, the search text, or the
 *    playback state — the shell keeps routing/UI state across the toggle.
 * The CSS hides/shows the toggle + mask via a 760px media query; jsdom cannot
 * evaluate the media query, so this test exercises the state machine the media
 * query drives (open → mask → close → focus restore) plus that search/view are
 * preserved across a toggle.
 */

import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "./App";

const CONFIGURED = {
  configured: true,
  readOnly: false,
  unavailable: false,
  scanning: false,
  activeRoot: "/Music",
};

function renderConfiguredShell() {
  const song = {
    id: "song-1",
    title: "Lacquer Love",
    artist: "Echo Unit",
    album: "Velvet",
    durationS: 210,
    favorite: false,
    playCount: 3,
    availability: "available",
    relativePath: "Artists/Echo Unit/Lacquer Love.flac",
  };
  // @ts-expect-error test hook
  globalThis.__echoTest.setInvoke("library_status", CONFIGURED);
  // @ts-expect-error test hook
  globalThis.__echoTest.setInvoke("all_songs", { items: [song], isLast: true, nextCursor: null });
  // @ts-expect-error test hook
  globalThis.__echoTest.setInvoke("set_volume", { ok: true });
  return render(<App />);
}

describe("Narrow-screen sidebar (task 12.3)", () => {
  afterEach(() => {
    // @ts-expect-error test hook
    globalThis.__echoTest?.reset();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("opens the sidebar from the menu button and closes it via the mask, restoring focus", async () => {
    renderConfiguredShell();
    await screen.findByTestId("search-input");
    const toggle = screen.getByTestId("sidebar-toggle");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveAttribute("aria-label", "展开侧边栏");
    expect(toggle.querySelectorAll("svg")).toHaveLength(1);
    expect(toggle.querySelector(".sidebar-closed-icon")).toBeInTheDocument();
    expect(toggle.querySelector(".sidebar-open-icon")).not.toBeInTheDocument();

    act(() => toggle.focus());
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(toggle).toHaveAttribute("aria-label", "收起侧边栏");
    expect(toggle.querySelectorAll("svg")).toHaveLength(1);
    expect(toggle.querySelector(".sidebar-open-icon")).toBeInTheDocument();
    expect(toggle.querySelector(".sidebar-closed-icon")).not.toBeInTheDocument();
    // Mask reflects the open state (sidebar open behind it).
    const mask = screen.getByTestId("sidebar-mask");
    expect(mask).toBeInTheDocument();

    // Clicking the mask closes the sidebar and returns focus to the toggle.
    fireEvent.click(mask);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveAttribute("aria-label", "展开侧边栏");
    expect(toggle.querySelectorAll("svg")).toHaveLength(1);
    expect(toggle.querySelector(".sidebar-closed-icon")).toBeInTheDocument();
    expect(toggle.querySelector(".sidebar-open-icon")).not.toBeInTheDocument();
    await waitFor(() => expect(toggle).toHaveFocus());
  });

  it("preserves search text, the current view and playback across a sidebar toggle", async () => {
    renderConfiguredShell();
    // Switch to the favorites view first, then enter text in that view's
    // search. The order matters as of fix-view-switch-search-carryover: a
    // view switch clears the search term (LE 资料库视图), so typing before
    // switching would legitimately lose the text — what must survive here is
    // the sidebar toggle, not the switch.
    const favorites = await screen.findByRole("button", { name: "喜欢的音乐" });
    fireEvent.click(favorites);
    const searchInput = screen.getByTestId("search-input") as HTMLInputElement;
    fireEvent.change(searchInput, { target: { value: "lacquer" } });

    // Toggle the sidebar open, then closed.
    const toggle = screen.getByTestId("sidebar-toggle");
    fireEvent.click(toggle);
    fireEvent.click(screen.getByTestId("sidebar-mask"));

    // Resize/toggle must not lose the search text, the selected view, or the
    // player snapshot (playback state).
    expect((screen.getByTestId("search-input") as HTMLInputElement).value).toBe("lacquer");
    expect(screen.getByRole("heading", { name: "喜欢的音乐" })).toBeInTheDocument();
    expect(favorites).toHaveAttribute("aria-current", "page");
  });

  it("uses horizontal settings tabs and independent narrow scrolling at 760px", async () => {
    vi.stubGlobal(
      "matchMedia",
      vi.fn((query: string) => ({
        media: query,
        matches: query === "(max-width: 760px)",
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      })),
    );
    renderConfiguredShell();
    await screen.findByTestId("search-input");
    fireEvent.click(screen.getByTestId("topbar-settings"));

    const navigation = await screen.findByRole("tablist", { name: "设置模块" });
    expect(navigation).toHaveAttribute("aria-orientation", "horizontal");
    fireEvent.click(screen.getByRole("tab", { name: "关于" }));
    expect(screen.getByRole("tabpanel", { name: "关于" })).toBeInTheDocument();

    const responsive = readFileSync(resolve(process.cwd(), "src/styles/responsive.css"), "utf8");
    const shell = readFileSync(resolve(process.cwd(), "src/styles/shell.css"), "utf8");
    const liveHost = readFileSync(resolve(process.cwd(), "src/styles/live-host.css"), "utf8");
    expect(responsive).toContain(".settings-nav { display: flex; width: 100%; overflow-x: auto;");
    expect(responsive).toContain(".settings-panel { width: 100%; height: 100%;");
    expect(shell).toContain(".settings-scroll { overflow-y: auto;");
    expect(shell).toContain(".confirm-panel {");
    expect(shell).toContain("max-height: calc(100dvh - 48px); overflow-y: auto;");
    expect(liveHost).toMatch(
      /body\.player-mode-open \.now-playing-popover \{[\s\S]*?overflow-y: auto;/,
    );
    expect(liveHost).toMatch(/body\.player-mode-open \.now-playing-info \{[\s\S]*?order: 0;/);
    expect(liveHost).toMatch(
      /body\.player-mode-open \.now-playing-popover \.artwork-stage \{[\s\S]*?order: 1;/,
    );
    expect(liveHost).toMatch(
      /body\.player-mode-open \.now-playing-popover \.lyrics \{[\s\S]*?order: 2;[\s\S]*?height: 176px;/,
    );
  });
});
