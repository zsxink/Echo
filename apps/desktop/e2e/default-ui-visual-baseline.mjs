import { createHash } from "node:crypto";
import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { assertSidebarToggleIcon } from "./sidebar-toggle-icon.mjs";
const EVIDENCE_DIR = resolve(
  fileURLToPath(new URL(".", import.meta.url)),
  "../../../openspec/changes/modernize-desktop-ui-and-themes/evidence/default-ui-visual-baseline",
);
const DEFAULT_VIEWPORTS = [
  [1440, 900],
  [1100, 900],
  [760, 900],
  [480, 844],
];

export async function assertDefaultUiVisualBaseline({
  cdp,
  goto,
  assert: rawAssert,
  evalJs,
  waitFor,
  sleep,
  pass,
  fail,
}) {
  const manifest = {
    schemaVersion: 1,
    source: {
      productionEntry: "apps/desktop/e2e/e2e-entry.tsx",
      mockEntry: "apps/desktop/e2e/mock-bridge-state.ts",
      reproduction: "pnpm --dir apps/desktop build && pnpm --dir apps/desktop test:e2e",
      pixelGate: false,
    },
    captures: [],
  };

  const check = (condition, message) => {
    if (!condition) fail(`3.5: ${message}`);
  };
  const viewport = async (width, height) => {
    await cdp.call("Emulation.setDeviceMetricsOverride", {
      width,
      height,
      deviceScaleFactor: 1,
      mobile: false,
    });
  };
  const settle = async () => {
    const imagesReady = await waitFor(
      `(() => {
        const visible = [...document.images].filter((image) => {
          const rect = image.getBoundingClientRect();
          return rect.width > 0 && rect.height > 0 && rect.bottom >= 0 && rect.top <= innerHeight;
        });
        return visible.every((image) => image.complete) ? true : null;
      })()`,
      5000,
    );
    check(imagesReady, "visible artwork did not finish loading before capture");
    const imageFailures = await evalJs(`(async () => {
      await document.fonts.ready;
      const visible = [...document.images].filter((image) => {
        const rect = image.getBoundingClientRect();
        return rect.width > 0 && rect.height > 0 && rect.bottom >= 0 && rect.top <= innerHeight;
      });
      await Promise.all(visible.map((image) => image.decode().catch(() => null)));
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      return visible.filter((image) => image.naturalWidth === 0).map((image) => image.src);
    })()`);
    check(imageFailures.length === 0, `broken artwork in baseline: ${imageFailures.join(",")}`);
    await sleep(260);
    const runningAnimations = await evalJs(
      `document.getAnimations().filter((animation) => animation.playState === 'running').length`,
    );
    check(
      runningAnimations === 0,
      `${runningAnimations} animation(s) remained unstable for capture`,
    );
  };
  const capture = async (file, metadata) => {
    await settle();
    const shot = await cdp.call("Page.captureScreenshot", {
      format: "png",
      captureBeyondViewport: false,
      fromSurface: true,
    });
    const bytes = Buffer.from(shot.data, "base64");
    writeFileSync(join(EVIDENCE_DIR, file), bytes);
    const entry = {
      file,
      ...metadata,
      sha256: createHash("sha256").update(bytes).digest("hex"),
    };
    manifest.captures.push(entry);
    return entry;
  };
  const open = async (seed, width, height, readyExpression) => {
    await viewport(width, height);
    await goto(seed);
    await rawAssert(readyExpression, `3.5: ${seed} did not render its expected production data`);
    await settle();
  };
  const exerciseNarrowScroll = async (width) => {
    if (width > 760) return;
    const before = await evalJs(`(() => {
      const list = document.querySelector('[data-testid="song-list"]');
      if (!list) return null;
      return { clientHeight: list.clientHeight, scrollHeight: list.scrollHeight };
    })()`);
    check(before && before.scrollHeight > before.clientHeight, `${width}px list cannot scroll`);
    await evalJs(`(() => {
      const list = document.querySelector('[data-testid="song-list"]');
      list.scrollTop = Math.min(140, list.scrollHeight - list.clientHeight);
    })()`);
    await sleep(120);
    const scrolled = await evalJs(`document.querySelector('[data-testid="song-list"]').scrollTop`);
    check(scrolled > 0, `${width}px list did not move after a real scrollTop change`);
    await evalJs(`document.querySelector('[data-testid="song-list"]').scrollTop = 0`);
    await settle();
  };
  const exerciseSidebarToggle = async (width) => {
    if (width > 760) return;
    await evalJs(
      `(() => { const toggle = document.querySelector('[data-testid="sidebar-toggle"]'); toggle.focus(); toggle.click(); })()`,
    );
    await assertSidebarToggleIcon({ assert: rawAssert, expanded: true });
    await evalJs(`document.querySelector('[data-testid="sidebar-mask"]').click()`);
    await assertSidebarToggleIcon({ assert: rawAssert, expanded: false });
    await evalJs(`document.activeElement?.blur()`);
  };
  const assertFrame = async (seed, expectedSongId, expectedCount) => {
    const result = await evalJs(`(() => {
      const problems = [];
      const require = (condition, message) => { if (!condition) problems.push(message); };
      const q = (selector) => document.querySelector(selector);
      const box = (selector) => {
        const element = q(selector);
        if (!element) return null;
        const rect = element.getBoundingClientRect();
        return { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom, width: rect.width, height: rect.height };
      };
      const near = (actual, expected, tolerance = 1) => Math.abs(actual - expected) <= tolerance;
      const visible = (selector) => {
        const element = q(selector);
        if (!element) return false;
        const style = getComputedStyle(element);
        const rect = element.getBoundingClientRect();
        return style.display !== 'none' && style.visibility !== 'hidden' && Number(style.opacity) > 0 && rect.width > 0 && rect.height > 0;
      };
      const width = innerWidth;
      const height = innerHeight;
      const state = window.__echoE2E__.state;
      const expected = ${JSON.stringify(expectedSongId)} ? state.songs.find((song) => song.id === ${JSON.stringify(expectedSongId)}) : null;
      const app = box('[data-testid="echo-shell"]');
      const sidebar = box('[data-testid="sidebar"]');
      const workspace = box('[data-testid="workspace"]');
      const topbar = box('[data-testid="workspace-topbar"]');
      const content = box('[data-testid="library-workspace"]');
      const player = box('[data-testid="playerbar"]');
      const head = box('.library-head');
      const tools = box('.library-tools');
      const list = q('[data-testid="song-list"]');
      const listBox = list?.getBoundingClientRect();
      require(app && near(app.top, 0) && near(app.left, 0), 'app does not start at the viewport origin');
      require(topbar && near(topbar.height, 52), 'topbar is not 52px high');
      require(player && near(player.left, 0) && near(player.right, width) && near(player.bottom, height) && near(player.height, 78), 'player bar is not pinned to the full-width 78px bottom row');
      require(workspace && player && near(workspace.bottom, player.top), 'workspace and player rows overlap');
      require(content && tools && content.left <= tools.left && content.right >= tools.right, 'library tools escape the content area');
      require(head && topbar && listBox && head.top >= topbar.bottom && head.bottom <= listBox.top + 1, 'library header/tools do not precede the song list');
      require(head && tools && tools.top >= head.top - 1 && tools.bottom <= head.bottom + 1 && tools.left >= head.left - 1 && tools.right <= head.right + 1, 'library tools escape their header row');
      require(visible('[data-testid="import-button"]'), 'shared import entry is not visible');
      require(visible('[data-testid="search-field"]') && visible('[data-testid="topbar-settings"]'), 'search or settings is hidden');
      require(!q('[data-testid="workspace-topbar"] kbd') && !q('[data-testid="workspace-topbar"] [data-testid="import-button"]'), 'topbar contains a shortcut hint or import action');
      const search = box('[data-testid="search-field"]');
      const settings = box('[data-testid="topbar-settings"]');
      require(search && settings && settings.left - search.right >= 0 && settings.left - search.right <= 16 && near((search.top + search.bottom) / 2, (settings.top + settings.bottom) / 2), 'search and settings are not adjacent on the same row');
      require(document.documentElement.scrollWidth <= width && document.body.scrollWidth <= width, 'page has horizontal overflow');
      require(list && list.scrollWidth <= list.clientWidth + 1, 'song list has horizontal overflow');
      require(state.songs.length === ${expectedCount}, 'mock song count does not match the scenario');
      require(q('.library-total')?.textContent.includes(String(${expectedCount})), 'rendered total is not the mock total');
      const albumColumn = q('.track-table .col-album');
      if (width > 760) {
        require(sidebar && workspace && near(sidebar.left, 0) && near(sidebar.width, 232) && near(sidebar.right, workspace.left) && near(sidebar.bottom, player.top), 'wide sidebar/workspace columns are misplaced');
        require(getComputedStyle(q('[data-testid="sidebar-toggle"]')).display === 'none', 'narrow sidebar toggle leaked into wide layout');
        require(getComputedStyle(q('.topbar .crumb')).display !== 'none', 'wide breadcrumb is hidden');
        require(${expectedCount} === 0 || getComputedStyle(albumColumn).display !== 'none', 'wide album column is hidden');
        require(getComputedStyle(q('.player-options')).display !== 'none', 'wide player options are hidden');
        require(getComputedStyle(q('[data-testid="playerbar"]')).gridTemplateColumns.split(' ').length === 3, 'wide player is not three columns');
      } else {
        require(sidebar && sidebar.right <= 1, 'closed narrow sidebar remains on screen');
        require(workspace && near(workspace.left, 0) && near(workspace.right, width), 'narrow workspace does not fill the width');
        require(visible('[data-testid="sidebar-toggle"]'), 'narrow sidebar toggle is unavailable');
        require(getComputedStyle(q('.topbar .crumb')).display === 'none', 'narrow breadcrumb still consumes space');
        require(${expectedCount} === 0 || getComputedStyle(albumColumn).display === 'none', 'narrow album column is visible');
        require(getComputedStyle(q('.player-options')).display === 'none', 'narrow player options are visible');
        require(getComputedStyle(q('[data-testid="playerbar"]')).gridTemplateColumns.split(' ').length === 2, 'narrow player is not two columns');
      }
      const row = expected ? q('[data-testid="song-row-' + expected.id + '"]') : null;
      const playerTitle = q('[data-testid="playerbar"] .player-track-title-btn b')?.textContent ?? '';
      if (expected) {
        require(state.nowPlaying?.songId === expected.id, 'mock now-playing id differs from the scenario');
        require(row?.getAttribute('aria-current') === 'true', 'current mock song is not marked in the workspace');
        require(row?.querySelector('.track-title-text')?.textContent === expected.title, 'workspace title differs from mock data');
        require(playerTitle === expected.title, 'player title differs from mock data');
        require(q('[data-testid="playerbar"] .player-track-sub')?.textContent === expected.artist, 'player artist differs from mock detail data');
        require(q('[data-testid="playerbar"]')?.getAttribute('data-empty') === null, 'player remains empty with a current song');
        require(q('[data-testid="playerbar"]')?.getAttribute('data-playing') === 'false', 'baseline playback is not paused and stable');
      } else {
        require(state.nowPlaying === null && !q('.track-row'), 'empty scenario contains a song or current item');
        require(q('[data-testid="list-empty"]')?.textContent.includes('曲库为空'), 'configured empty library has no honest empty state');
        require(q('[data-testid="playerbar"]')?.getAttribute('data-empty') === 'true', 'empty player is not marked empty');
        require(q('#main-play')?.disabled && q('#progress')?.disabled, 'empty player controls are not disabled');
      }
      return {
        problems,
        evidence: {
          root: state.activeRoot,
          mockSongCount: state.songs.length,
          currentSongId: expected?.id ?? null,
          currentTitle: expected?.title ?? null,
          currentArtist: expected?.artist ?? null,
          renderedTitle: playerTitle,
        },
      };
    })()`);
    check(
      result.problems.length === 0,
      `${seed} frame assertions failed: ${result.problems.join("; ")}`,
    );
    return result.evidence;
  };
  const assertLongTitle = async () => {
    const result = await evalJs(`(() => {
      const song = window.__echoE2E__.state.songs[0];
      const row = document.querySelector('[data-testid="song-row-' + song.id + '"]');
      const title = row?.querySelector('.track-title-text');
      const artist = row?.querySelector('.track-artist');
      const playerTitle = document.querySelector('[data-testid="playerbar"] .player-track-title-btn b');
      const playerArtist = document.querySelector('[data-testid="playerbar"] .player-track-sub');
      const metrics = (element) => {
        if (!element) return null;
        const style = getComputedStyle(element);
        return {
          className: element.className,
          textLength: element.textContent.length,
          whiteSpace: style.whiteSpace,
          overflow: style.overflow,
          textOverflow: style.textOverflow,
          scrollWidth: element.scrollWidth,
          clientWidth: element.clientWidth,
        };
      };
      const clipped = (element) => {
        if (!element) return false;
        const style = getComputedStyle(element);
        return style.whiteSpace === 'nowrap' && style.overflow === 'hidden' && style.textOverflow === 'ellipsis' && element.scrollWidth > element.clientWidth;
      };
      const problems = [];
      if (title?.textContent !== song.title || playerTitle?.textContent !== song.title) problems.push('full long title did not reach both production surfaces');
      if (artist?.textContent !== song.artist || playerArtist?.textContent !== song.artist) problems.push('full long artist did not reach both production surfaces');
      if (!clipped(title) || !clipped(playerTitle)) problems.push('long title is not actually clipped with an ellipsis');
      if (!clipped(artist) || !clipped(playerArtist)) problems.push('long artist is not actually clipped with an ellipsis');
      if (document.documentElement.scrollWidth > innerWidth) problems.push('long metadata created page overflow');
      return {
        problems,
        measurements: { title: metrics(title), artist: metrics(artist), playerTitle: metrics(playerTitle), playerArtist: metrics(playerArtist) },
        evidence: { currentSongId: song.id, currentTitle: song.title, currentArtist: song.artist, currentAlbum: song.album },
      };
    })()`);
    check(
      result.problems.length === 0,
      `long-title assertions failed: ${result.problems.join("; ")} (${JSON.stringify(result.measurements)})`,
    );
    return result.evidence;
  };

  mkdirSync(EVIDENCE_DIR, { recursive: true });
  try {
    await cdp.call("Emulation.setEmulatedMedia", {
      features: [{ name: "prefers-reduced-motion", value: "reduce" }],
    });

    for (const [width, height] of DEFAULT_VIEWPORTS) {
      const songId = "visual-default-song-04";
      await open(
        "visual-default",
        width,
        height,
        `(() => {
          const song = window.__echoE2E__.state.songs.find((item) => item.id === '${songId}');
          return !!document.querySelector('[data-testid="song-row-${songId}"]') &&
            document.querySelector('[data-testid="playerbar"] .player-track-title-btn b')?.textContent === song?.title &&
            document.querySelector('[data-testid="playerbar"] .player-track-sub')?.textContent === song?.artist;
        })()`,
      );
      await exerciseNarrowScroll(width);
      await exerciseSidebarToggle(width);
      const evidence = await assertFrame("visual-default", songId, 18);
      await capture(`default-${width}x${height}.png`, {
        scenario: "default-library-and-player",
        seed: "visual-default",
        viewport: { width, height },
        mock: evidence,
        assertions: [
          "52px topbar; adjacent search/settings; shared library tools",
          "wide sidebar or closed narrow drawer; no horizontal page/list overflow",
          "78px full-width player; current UUID/title/artist match mock data",
          ...(width <= 760
            ? [
                "one visible state-matched sidebar icon inside the 52px topbar in closed and open states; album/options collapse and song list scrolls vertically",
              ]
            : []),
        ],
      });
    }

    await open("visual-empty", 1440, 900, `!!document.querySelector('[data-testid="list-empty"]')`);
    const emptyEvidence = await assertFrame("visual-empty", null, 0);
    await capture("empty-1440x900.png", {
      scenario: "configured-empty-library",
      seed: "visual-empty",
      viewport: { width: 1440, height: 900 },
      mock: emptyEvidence,
      assertions: [
        "zero mock songs produce an explicit empty state and zero total",
        "empty player controls are disabled; shared import remains available",
        "default shell geometry and overflow invariants hold",
      ],
    });

    for (const [width, height] of [
      [1440, 900],
      [480, 844],
    ]) {
      const seed = "visual-long-title";
      const songId = "visual-long-title-song-00";
      await open(
        seed,
        width,
        height,
        `(() => {
          const song = window.__echoE2E__.state.songs[0];
          return song?.id === '${songId}' && !!document.querySelector('[data-testid="song-row-${songId}"]') &&
            document.querySelector('[data-testid="playerbar"] .player-track-title-btn b')?.textContent === song.title &&
            document.querySelector('[data-testid="playerbar"] .player-track-sub')?.textContent === song.artist;
        })()`,
      );
      await exerciseNarrowScroll(width);
      await assertFrame(seed, songId, 18);
      const evidence = await assertLongTitle();
      await capture(`long-title-${width}x${height}.png`, {
        scenario: "long-title-workspace-and-player",
        seed,
        viewport: { width, height },
        mock: evidence,
        assertions: [
          "full mock title/artist are present in both workspace and player",
          "computed nowrap/hidden/ellipsis clips both long fields with real overflow",
          "long metadata creates no horizontal page or list overflow",
        ],
      });
    }

    const readonlySongId = "visual-readonly-song-04";
    await open(
      "visual-readonly",
      1100,
      900,
      `!!document.querySelector('[data-testid="song-row-${readonlySongId}"]') &&
        document.querySelector('[data-testid="import-button"]')?.disabled`,
    );
    await assertFrame("visual-readonly", readonlySongId, 18);
    const readonlyEvidence = await evalJs(`(() => {
      const importButton = document.querySelector('[data-testid="import-button"]');
      const createButton = document.querySelector('[data-testid="create-playlist"]');
      const favorites = [...document.querySelectorAll('.track-row .row-action.favorite')];
      const playNext = [...document.querySelectorAll('.track-row .row-action.play-next')];
      const before = window.__echoE2E__.calls.filter((name) => name === 'choose_and_import_files').length;
      importButton.click();
      const after = window.__echoE2E__.calls.filter((name) => name === 'choose_and_import_files').length;
      return {
        readOnly: window.__echoE2E__.state.readOnly,
        importDisabled: importButton.disabled,
        importTitle: importButton.title,
        importOpacity: getComputedStyle(importButton).opacity,
        importCursor: getComputedStyle(importButton).cursor,
        createDisabled: createButton.disabled,
        favoritesDisabled: favorites.length > 0 && favorites.every((button) => button.disabled),
        playNextDisabled: playNext.length > 0 && playNext.every((button) => button.disabled),
        importCallsBefore: before,
        importCallsAfter: after,
      };
    })()`);
    check(
      readonlyEvidence.readOnly &&
        readonlyEvidence.importDisabled &&
        readonlyEvidence.importTitle === "当前音乐库为只读状态" &&
        Number(readonlyEvidence.importOpacity) < 1 &&
        readonlyEvidence.importCursor === "not-allowed" &&
        readonlyEvidence.createDisabled &&
        readonlyEvidence.favoritesDisabled &&
        readonlyEvidence.playNextDisabled &&
        readonlyEvidence.importCallsAfter === readonlyEvidence.importCallsBefore,
      `read-only controls are not visibly and behaviorally disabled: ${JSON.stringify(readonlyEvidence)}`,
    );
    await capture("readonly-1100x900.png", {
      scenario: "read-only-library",
      seed: "visual-readonly",
      viewport: { width: 1100, height: 900 },
      mock: {
        root: "/mock/visual-readonly",
        currentSongId: readonlySongId,
        readOnly: true,
        disabledControls: ["import", "create-playlist", "row-favorite", "row-play-next"],
      },
      assertions: [
        "read-only mock status reaches disabled import/create/write controls",
        "disabled import has visible reduced opacity/not-allowed cursor and issues no IPC command",
        "normal library and player geometry remains stable",
      ],
    });

    await open("visual-error", 1100, 900, `!!document.querySelector('[data-testid="list-error"]')`);
    const errorEvidence = await evalJs(`(() => {
      const alert = document.querySelector('[data-testid="list-error"]');
      const retry = alert.querySelector('button');
      const rect = retry.getBoundingClientRect();
      const hit = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
      return {
        failureArmed: window.__echoE2E__.state.allSongsFailure,
        role: alert.getAttribute('role'),
        text: alert.querySelector('p')?.textContent.trim() ?? '',
        retryVisible: rect.width > 0 && rect.height > 0 && getComputedStyle(retry).visibility !== 'hidden',
        retryHit: hit === retry || retry.contains(hit),
        requestCount: window.__echoE2E__.calls.filter((name) => name === 'all_songs').length,
        falseEmpty: !!document.querySelector('[data-testid="list-empty"]'),
        rows: document.querySelectorAll('.track-row').length,
      };
    })()`);
    check(
      errorEvidence.failureArmed &&
        errorEvidence.role === "alert" &&
        errorEvidence.text.includes("音乐库暂不可用") &&
        errorEvidence.retryVisible &&
        errorEvidence.retryHit &&
        errorEvidence.requestCount > 0 &&
        !errorEvidence.falseEmpty &&
        errorEvidence.rows === 0,
      `request failure did not produce visible retry feedback: ${JSON.stringify(errorEvidence)}`,
    );
    const errorEntry = await capture("error-1100x900.png", {
      scenario: "real-all-songs-request-failure",
      seed: "visual-error",
      viewport: { width: 1100, height: 900 },
      mock: {
        root: "/mock/visual-error",
        failedCommand: "all_songs",
        ipcErrorCode: "unavailable",
        requestCountBeforeRetry: errorEvidence.requestCount,
        feedback: errorEvidence.text,
      },
      assertions: [
        "typed IPC error rejects the real useSongs request and renders role=alert",
        "visible uncovered retry button replaces any false empty state",
        "error feedback stays inside the production library frame",
      ],
    });
    await evalJs(`(() => {
      window.__echoE2E__.state.allSongsFailure = false;
      document.querySelector('[data-testid="list-error"] button').click();
    })()`);
    await rawAssert(
      `!!document.querySelector('[data-testid="song-row-visual-error-song-00"]') && !document.querySelector('[data-testid="list-error"]')`,
      "3.5: retry did not recover the real all_songs request",
    );
    const recovery = await evalJs(`(() => ({
      songId: document.querySelector('.track-row')?.getAttribute('data-song-id'),
      title: document.querySelector('.track-row .track-title-text')?.textContent,
      requestCount: window.__echoE2E__.calls.filter((name) => name === 'all_songs').length,
      failureArmed: window.__echoE2E__.state.allSongsFailure,
    }))()`);
    check(
      recovery.songId === "visual-error-song-00" &&
        recovery.title === "基线曲目 00" &&
        recovery.requestCount > errorEvidence.requestCount &&
        !recovery.failureArmed,
      `retry recovery did not render mock data: ${JSON.stringify(recovery)}`,
    );
    errorEntry.recovery = recovery;

    writeFileSync(join(EVIDENCE_DIR, "manifest.json"), `${JSON.stringify(manifest, null, 2)}\n`);
    pass(
      `3.5: ${manifest.captures.length} production visual references cover 1440/1100/760/480px, empty/long-title/read-only/error states with real retry recovery`,
    );
  } finally {
    await cdp.call("Emulation.setEmulatedMedia", { media: "", features: [] });
    await cdp.call("Emulation.clearDeviceMetricsOverride");
  }
}
