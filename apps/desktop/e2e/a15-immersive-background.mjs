export async function assertImmersiveBackgroundScenarios({
  goto,
  cdp,
  evalJs,
  waitFor,
  sleep,
  fail,
  pass,
}) {
  await goto("medium");
  try {
    await cdp.call("Emulation.setDeviceMetricsOverride", {
      width: 1280,
      height: 800,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await sleep(200);

    await evalJs(`(() => {
      const rows = [...document.querySelectorAll('[data-testid^="song-row-"]')];
      const row = rows[4];
      if (!row) throw new Error('no library row at index 4');
      row.click();
    })()`);
    await waitFor(
      `document.querySelector('[data-testid="playerbar"]')?.getAttribute('data-empty') === null`,
    );
    await evalJs(`document.querySelector('[data-testid="now-playing-trigger"]').click()`);
    await waitFor(`!!document.querySelector('[data-testid="immersive"]')`);
    await evalJs(`document.querySelector('[data-testid="queue-trigger"]').click()`);
    await waitFor(`!!document.querySelector('[data-testid="queue-panel"]')`);

    const workspaceBefore = await evalJs(`(() => ({
      workspace: document.documentElement.style.getPropertyValue('--workspace-background'),
      background: getComputedStyle(document.documentElement).getPropertyValue('--bg').trim(),
    }))()`);

    const readTint = () =>
      evalJs(`(() => {
        const body = document.body;
        const pop = document.querySelector('[data-testid="immersive"]');
        const bar = document.querySelector('[data-testid="playerbar"]');
        const queue = document.querySelector('[data-testid="queue-panel"]');
        if (!pop || !bar || !queue) return null;
        const properties = [
          '--player-background', '--player-glow', '--player-glow-2', '--player-tint',
          '--player-on', '--player-accent', '--player-accent-hover',
          '--player-accent-strong', '--player-accent-strong-hover', '--player-on-accent',
        ];
        const tokens = (element) => {
          const style = getComputedStyle(element);
          return properties.map((property) => style.getPropertyValue(property).trim());
        };
        const root = document.documentElement;
        const resolved = getComputedStyle(body).getPropertyValue('--player-background').trim();
        const probe = document.createElement('span');
        probe.style.color = body.style.getPropertyValue('--player-glow-2');
        body.appendChild(probe);
        const glow2Paint = getComputedStyle(probe).color;
        probe.remove();
        return {
          outcome: body.getAttribute('data-artwork-tint'),
          classes: body.className,
          inline: body.style.getPropertyValue('--player-background'),
          ink: body.style.getPropertyValue('--player-on'),
          resolved,
          painted: getComputedStyle(pop).backgroundColor,
          foreground: getComputedStyle(pop).color,
          bodyTokens: tokens(body),
          surfaceTokens: tokens(pop),
          barTokens: tokens(bar),
          queueTokens: tokens(queue),
          barForeground: getComputedStyle(bar).color,
          queueForeground: getComputedStyle(queue).color,
          queuePainted: getComputedStyle(queue).backgroundColor,
          glows: getComputedStyle(pop, '::before').backgroundImage,
          glow2Paint,
          rootPlayer: root.style.getPropertyValue('--player-background'),
          workspace: root.style.getPropertyValue('--workspace-background'),
          background: getComputedStyle(root).getPropertyValue('--bg').trim(),
        };
      })()`);

    const settle = async (readyExpr) => {
      const ok = await waitFor(readyExpr);
      if (!ok) fail(`A15: the immersive tint never settled (${readyExpr})`);
      await sleep(900);
      const synchronized = await waitFor(
        `(() => {
        const pop = document.querySelector('[data-testid="immersive"]');
        const bar = document.querySelector('[data-testid="playerbar"]');
        const queue = document.querySelector('[data-testid="queue-panel"]');
        if (!pop || !bar || !queue) return null;
        const foreground = getComputedStyle(pop).color;
        return getComputedStyle(bar).color === foreground && getComputedStyle(queue).color === foreground;
      })()`,
        2000,
      );
      if (!synchronized) fail("A15: the three surface foreground transitions never converged");
      const tint = await readTint();
      if (!tint) fail("A15: a player surface closed while reading its tint");
      return tint;
    };

    const assertShared = (tint, label) => {
      if (tint.painted !== tint.resolved || tint.queuePainted !== tint.resolved) {
        fail(
          `A15: ${label}: surfaces paint ${tint.painted} / ${tint.queuePainted}, expected ${tint.resolved}`,
        );
      }
      const expectedTokens = JSON.stringify(tint.bodyTokens);
      for (const [surface, tokens] of [
        ["immersive", tint.surfaceTokens],
        ["player bar", tint.barTokens],
        ["queue", tint.queueTokens],
      ]) {
        if (JSON.stringify(tokens) !== expectedTokens) {
          fail(`A15: ${label}: ${surface} does not inherit the complete body player token set`);
        }
      }
      if (tint.barForeground !== tint.foreground || tint.queueForeground !== tint.foreground) {
        fail(
          `A15: ${label}: the three surfaces do not share the paired player foreground (${JSON.stringify(
            {
              immersive: tint.foreground,
              playerbar: tint.barForeground,
              queue: tint.queueForeground,
              playerOn: tint.bodyTokens[4],
            },
          )})`,
        );
      }
      if (!tint.glows.includes("radial-gradient") || !tint.glows.includes(tint.glow2Paint)) {
        fail(`A15: ${label}: the production immersive pseudo-element does not paint glow2`);
      }
      if (
        tint.workspace !== workspaceBefore.workspace ||
        tint.background !== workspaceBefore.background
      ) {
        fail(`A15: ${label}: player colours overwrote the workspace background`);
      }
    };

    const luminanceOf = (cssColor) =>
      evalJs(`(() => {
        const canvas = document.createElement('canvas');
        canvas.width = 1;
        canvas.height = 1;
        const ctx = canvas.getContext('2d');
        ctx.fillStyle = 'rgb(0 0 0)';
        ctx.fillStyle = ${JSON.stringify(cssColor)};
        ctx.fillRect(0, 0, 1, 1);
        const [red, green, blue] = ctx.getImageData(0, 0, 1, 1).data;
        const channel = (v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
        return 0.2126 * channel(red / 255) + 0.7152 * channel(green / 255) + 0.0722 * channel(blue / 255);
      })()`);
    const ratio = (first, second) => {
      const [hi, lo] = [first, second].sort((a, b) => b - a);
      return (hi + 0.05) / (lo + 0.05);
    };
    const checkContrast = async (tint, label, minimum) => {
      const paper = await luminanceOf(tint.inline);
      const ink = await luminanceOf(tint.ink);
      const contrast = paper === null || ink === null ? 0 : ratio(paper, ink);
      if (contrast < minimum) {
        fail(
          `A15: ${label}: ink ${tint.ink} on ${tint.inline} is only ${contrast.toFixed(1)}:1 (needs ${minimum}:1)`,
        );
      }
      return paper;
    };

    const covered = await settle(`document.body.getAttribute('data-artwork-tint') === 'cover'`);
    if (!covered.inline || !covered.ink) {
      fail("A15: a cover-bearing song did not publish its complete light palette");
    }
    if (!covered.classes.includes("player-mode-light")) {
      fail("A15: the default immersive background is not player-mode-light");
    }
    assertShared(covered, "default light cover");
    const coveredPaper = await checkContrast(covered, "default light cover", 7);
    if (coveredPaper === null || coveredPaper < 0.6) {
      fail(`A15: the default cover background ${covered.inline} is not 素白`);
    }

    await evalJs(`window.__echoE2E__.invoke("set_immersive_background_style", { style: "dark" })`);
    const dark = await settle(`(() => {
      const body = document.body;
      return body.classList.contains('player-mode-dark') &&
        body.style.getPropertyValue('--player-background') !== ${JSON.stringify(covered.inline)};
    })()`);
    if (dark.classes.includes("player-mode-light")) {
      fail("A15: the light body class survived the immediate deep switch");
    }
    assertShared(dark, "deep cover");
    const darkPaper = await checkContrast(dark, "deep cover", 4.5);
    if (darkPaper === null || darkPaper > 0.25) {
      fail(`A15: the deep cover background ${dark.inline} is not dark`);
    }

    await evalJs(`(() => {
      const rows = [...document.querySelectorAll('[data-testid^="song-row-"]')];
      const row = rows[7];
      if (!row) throw new Error('no library row at index 7');
      row.click();
    })()`);
    const second = await settle(`(() => {
      const body = document.body;
      return body.getAttribute('data-artwork-tint') === 'cover' &&
        body.style.getPropertyValue('--player-background') !== ${JSON.stringify(dark.inline)};
    })()`);
    assertShared(second, "second deep cover");
    if (second.inline === dark.inline) {
      fail("A15: two different covers produced the same deep background");
    }

    await evalJs(`(() => {
      const rows = [...document.querySelectorAll('[data-testid^="song-row-"]')];
      const row = rows[0];
      if (!row) throw new Error('no library row at index 0');
      row.click();
    })()`);
    const bare = await settle(`document.body.getAttribute('data-artwork-tint') === 'none'`);
    if (!bare.inline || bare.inline !== bare.rootPlayer) {
      fail("A15: no-cover did not publish the current theme and preference safe fallback");
    }
    assertShared(bare, "deep no-cover fallback");
    await checkContrast(bare, "deep no-cover fallback", 4.5);
    if (bare.resolved === second.resolved) {
      fail("A15: a no-cover song retained the previous cover background");
    }

    pass(
      "A15: 默认素白与深邃即时切换共用双调色板，沉浸/播放栏/队列同步完整 token 和 glow2，切歌与无封面回退保持 WCAG 且工作区背景不变",
    );
  } finally {
    await cdp.call("Emulation.clearDeviceMetricsOverride");
  }
}
