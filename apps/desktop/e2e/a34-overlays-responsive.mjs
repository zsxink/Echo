import { writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export async function assertOverlaysResponsive({
  cdp,
  goto,
  assert: rawAssert,
  evalJs,
  sleep,
  pass,
}) {
  const assert = (expression, message) =>
    rawAssert(expression, message ?? `3.4 assertion: ${expression}`);
  const viewport = async (width, height = 900) => {
    await cdp.call("Emulation.setDeviceMetricsOverride", {
      width,
      height,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await sleep(120);
  };
  const openSettings = async () => {
    await evalJs(`(() => {
      const button = document.querySelector('[data-testid="topbar-settings"]');
      button.focus();
      button.click();
    })()`);
    await assert(`!!document.querySelector('[data-testid="settings"] [role="dialog"]')`);
  };
  const escape = async () => {
    await evalJs(
      `window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))`,
    );
  };
  const openDeleteConfirmation = async () => {
    const triggerState = await evalJs(`(() => {
      const row = document.querySelector('[data-testid^="song-row-"]');
      const trigger = row?.querySelector('[aria-label="歌曲操作"]');
      if (!trigger) return { row: !!row, trigger: false };
      trigger.scrollIntoView({ block: 'center' });
      trigger.click();
      return {
        row: row.dataset.testid,
        trigger: true,
        disabled: trigger.disabled,
        inert: !!trigger.closest('[inert]'),
      };
    })()`);
    await assert(
      `!!document.querySelector('[data-testid="song-menu"]')`,
      `3.4: song menu did not open (${JSON.stringify(triggerState)})`,
    );
    await evalJs(`(() => {
      const item = [...document.querySelectorAll('[role="menuitem"]')].find(
        (node) => node.textContent.trim() === '删除',
      );
      item.click();
    })()`);
    await assert(`!!document.querySelector('.confirm-layer [role="alertdialog"]')`);
  };
  const openImmersive = async () => {
    await evalJs(`(() => {
      if (document.querySelector('[data-testid="playerbar"]')?.getAttribute('data-empty') !== null) {
        document.querySelector('[data-testid^="song-row-"]')?.click();
      }
    })()`);
    await assert(
      `document.querySelector('[data-testid="playerbar"]')?.getAttribute('data-empty') === null`,
    );
    await assert(`(() => {
      const trigger = document.querySelector('[data-testid="now-playing-trigger"]');
      return !!trigger && !trigger.disabled;
    })()`);
    await evalJs(`(() => {
      const trigger = document.querySelector('[data-testid="now-playing-trigger"]');
      trigger.focus();
      trigger.click();
    })()`);
    await assert(
      `document.querySelector('[data-testid="immersive"]')?.getAttribute('data-phase') === 'open'`,
    );
    await sleep(300);
  };
  const closeImmersive = async () => {
    await evalJs(`document.querySelector('[data-testid="close-player-mode"]').click()`);
    await assert(`!document.querySelector('[data-testid="immersive"]')`);
  };
  const capture = async (name) => {
    await sleep(260);
    const shot = await cdp.call("Page.captureScreenshot", {
      format: "png",
      captureBeyondViewport: false,
    });
    writeFileSync(join(tmpdir(), name), Buffer.from(shot.data, "base64"));
  };

  try {
    await viewport(1100);
    await goto("medium");
    await openSettings();
    await assert(`(() => {
      const panel = document.querySelector('.settings-panel').getBoundingClientRect();
      const nav = document.querySelector('.settings-nav');
      return innerWidth === 1100 && panel.left >= 0 && panel.right <= innerWidth &&
        nav.getAttribute('aria-orientation') === 'vertical' &&
        document.querySelector('[data-testid="workspace-topbar"]').hasAttribute('inert') &&
        getComputedStyle(document.querySelector('.settings-scroll')).overflowY === 'auto';
    })()`);

    await evalJs(`(() => {
      window.__echoE2E__.emit('app://file-drop-state', { active: true });
      window.__echoE2E__.emit('app://file-drop-rejection', { message: '不支持播放该文件或文件夹' });
    })()`);
    await assert(`(() => {
      const toast = document.querySelector('.toast');
      const settings = document.querySelector('.settings-layer');
      const drop = document.querySelector('.file-drop-overlay');
      return toast?.getAttribute('role') === 'alert' &&
        toast.classList.contains('is-error') &&
        Number(getComputedStyle(toast.parentElement).zIndex) === 130 &&
        Number(getComputedStyle(settings).zIndex) === 60 &&
        Number(getComputedStyle(drop).zIndex) === 110 &&
        getComputedStyle(drop).pointerEvents === 'none' &&
        drop.querySelector('.file-drop-overlay-sub')?.textContent === '仅播放支持的音频文件' &&
        !drop.querySelector('button, [tabindex]');
    })()`);
    await escape();
    await assert(`!document.querySelector('[data-testid="settings"]') &&
      !!document.querySelector('.file-drop-overlay') &&
      document.activeElement === document.querySelector('[data-testid="topbar-settings"]') &&
      !document.querySelector('[data-testid="workspace-topbar"]').hasAttribute('inert')`);
    await evalJs(`window.__echoE2E__.emit('app://file-drop-state', { active: false })`);

    await viewport(760);
    await goto("medium");
    await openSettings();
    await assert(`(() => {
      const panel = document.querySelector('.settings-panel').getBoundingClientRect();
      const player = document.querySelector('[data-testid="playerbar"]').getBoundingClientRect();
      const nav = document.querySelector('.settings-nav');
      const scroll = document.querySelector('.settings-scroll');
      return innerWidth === 760 && panel.left >= 0 && panel.right <= innerWidth &&
        panel.top >= 0 && panel.bottom <= player.top + 1 &&
        nav.getAttribute('aria-orientation') === 'horizontal' &&
        getComputedStyle(nav).overflowX === 'auto' &&
        scroll.clientHeight > 0 && scroll.scrollHeight >= scroll.clientHeight;
    })()`);
    await evalJs(`(() => {
      const nav = document.querySelector('.settings-nav');
      nav.scrollLeft = nav.scrollWidth;
      document.querySelector('#settings-tab-about').click();
    })()`);
    await assert(`!!document.querySelector('#settings-panel-about .about-content') &&
      !document.querySelector('#settings-panel-about h2')`);
    await capture("echo-3.4-settings-760.png");

    await viewport(480, 844);
    await assert(`(() => {
      const panel = document.querySelector('.settings-panel').getBoundingClientRect();
      return innerWidth === 480 && panel.left >= 0 && panel.right <= innerWidth &&
        document.documentElement.scrollWidth <= innerWidth &&
        document.querySelector('.settings-nav').getAttribute('aria-orientation') === 'horizontal';
    })()`);
    await escape();
    await assert(`!document.querySelector('[data-testid="settings"]')`);

    await evalJs(`(() => {
      const toggle = document.querySelector('[data-testid="sidebar-toggle"]');
      toggle.focus();
      toggle.click();
    })()`);
    await assert(`(() => {
      const sidebar = document.querySelector('[data-testid="sidebar"]').getBoundingClientRect();
      return document.body.classList.contains('sidebar-open') && sidebar.left >= -1 &&
        !document.querySelector('[data-testid="sidebar-mask"]').hidden;
    })()`);
    await escape();
    await assert(`!document.body.classList.contains('sidebar-open') &&
      document.activeElement === document.querySelector('[data-testid="sidebar-toggle"]')`);

    await openDeleteConfirmation();
    await assert(`document.activeElement?.textContent.trim() === '取消'`);
    await evalJs(`(() => {
      window.__echoE2E__.emit('app://file-drop-state', { active: true });
      window.__echoE2E__.emit('app://file-drop-rejection', { message: '不支持播放该文件或文件夹' });
    })()`);
    await assert(`(() => {
      const confirm = document.querySelector('.confirm-layer');
      const toast = document.querySelector('.toast');
      return Number(getComputedStyle(confirm).zIndex) === 90 &&
        Number(getComputedStyle(toast.parentElement).zIndex) === 130 &&
        toast.getAttribute('role') === 'alert';
    })()`);
    await escape();
    await assert(`!document.querySelector('.confirm-layer') &&
      !!document.querySelector('[data-testid="song-menu"]') &&
      !!document.querySelector('.file-drop-overlay')`);
    await evalJs(`window.__echoE2E__.emit('app://file-drop-state', { active: false })`);
    await escape();
    await assert(`!document.querySelector('[data-testid="song-menu"]')`);

    await viewport(360, 780);
    await openDeleteConfirmation();
    await assert(`(() => {
      const panel = document.querySelector('.confirm-panel').getBoundingClientRect();
      const buttons = [...document.querySelectorAll('.confirm-actions .btn')];
      return innerWidth === 360 && panel.left >= 0 && panel.right <= innerWidth &&
        panel.top >= 0 && panel.bottom <= innerHeight &&
        buttons.every((button) => {
          const rect = button.getBoundingClientRect();
          return rect.left >= panel.left && rect.right <= panel.right;
        });
    })()`);
    await capture("echo-3.4-confirm-360.png");
    await evalJs(`document.querySelector('.confirm-actions .btn').click()`);
    await assert(`!document.querySelector('.confirm-layer')`);

    await viewport(1100);
    await goto("medium");
    await openImmersive();
    await assert(`(() => {
      const surface = document.querySelector('[data-testid="immersive"]');
      const title = surface.querySelector('.now-title');
      const current = surface.querySelector('.lyric-line.is-current');
      return innerWidth === 1100 && document.documentElement.scrollWidth <= innerWidth &&
        getComputedStyle(title).fontSize === '32px' &&
        getComputedStyle(surface).gridTemplateColumns.split(' ').length === 2 &&
        (!current || getComputedStyle(current).fontSize === '22.5px');
    })()`);
    await closeImmersive();

    await viewport(880, 800);
    await goto("medium");
    await openImmersive();
    await assert(`(() => {
      const surface = document.querySelector('[data-testid="immersive"]');
      const info = surface.querySelector('.now-playing-info').getBoundingClientRect();
      const cover = surface.querySelector('.playing-cover').getBoundingClientRect();
      const lyrics = surface.querySelector('.lyrics');
      const lyricsRect = lyrics.getBoundingClientRect();
      return innerWidth === 880 && info.bottom <= cover.top && cover.bottom <= lyricsRect.top &&
        getComputedStyle(surface).overflowY === 'auto' &&
        Math.round(lyricsRect.height) === 304 &&
        document.documentElement.scrollWidth <= innerWidth;
    })()`);
    await capture("echo-3.4-immersive-880.png");
    await closeImmersive();

    await viewport(760, 800);
    await goto("medium");
    await openImmersive();
    await assert(`(() => {
      const surface = document.querySelector('[data-testid="immersive"]');
      const info = surface.querySelector('.now-playing-info').getBoundingClientRect();
      const cover = surface.querySelector('.playing-cover').getBoundingClientRect();
      const lyrics = surface.querySelector('.lyrics').getBoundingClientRect();
      return innerWidth === 760 && info.bottom <= cover.top && cover.bottom <= lyrics.top &&
        Math.round(lyrics.height) === 176 && getComputedStyle(surface).overflowY === 'auto' &&
        document.documentElement.scrollWidth <= innerWidth;
    })()`);
    await capture("echo-3.4-immersive-760.png");

    await viewport(480, 600);
    await evalJs(`(() => {
      const surface = document.querySelector('[data-testid="immersive"]');
      surface.scrollTop = surface.scrollHeight;
    })()`);
    await assert(`(() => {
      const surface = document.querySelector('[data-testid="immersive"]');
      return innerWidth === 480 && surface.scrollHeight > surface.clientHeight && surface.scrollTop > 0 &&
        document.querySelector('[data-testid="close-player-mode"]').getBoundingClientRect().top >= 0;
    })()`);
    await closeImmersive();

    pass(
      "3.4: settings/confirmation/toast/file-drop keyboard layers, inert and 1100/760/480/360px scrolling",
    );
  } finally {
    await evalJs(`window.__echoE2E__?.emit('app://file-drop-state', { active: false })`);
    await cdp.call("Emulation.clearDeviceMetricsOverride");
  }
}
