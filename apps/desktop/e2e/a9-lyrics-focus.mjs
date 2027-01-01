// A9: the dedicated focus button rearranges the existing immersive surface.
// The round trip owns real button geometry, keyboard focus, Escape layering and
// the measured metadata/lyrics gap after ordinary layout returns.

import { assertLyricsGapSettles } from "./a9-lyrics-offset.mjs";

/**
 * @param {{
 *   cdp: { call: (method: string, params?: object) => Promise<any> },
 *   evalJs: (expr: string) => Promise<any>,
 *   waitFor: (expr: string, timeout?: number) => Promise<boolean>,
 *   assert: (condExpr: string, msg: string) => Promise<void>,
 *   sleep: (ms: number) => Promise<void>,
 *   fail: (msg: string) => void,
 *   playing: string,
 * }} t
 */
export async function assertLyricsFocusRoundTrip({
  cdp,
  evalJs,
  waitFor,
  assert,
  sleep,
  fail,
  playing,
}) {
  const controls = await evalJs(`(() => {
    const block = document.querySelector('[data-testid="immersive"] .lyrics');
    const toggle = document.querySelector('#btn-toggle-lyrics-focus');
    const collapse = document.querySelector('#btn-collapse-immersive');
    const actions = document.querySelector('.immersive-top-actions');
    if (!block || !toggle || !collapse || !actions) return null;
    block.click();
    block.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    block.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
    const t = toggle.getBoundingClientRect();
    const c = collapse.getBoundingClientRect();
    const ti = toggle.querySelector('svg').getBoundingClientRect();
    const ci = collapse.querySelector('svg').getBoundingClientRect();
    const cs = getComputedStyle(actions);
    return {
      focusOpen: document.body.classList.contains('lyrics-focus-open'),
      toggle: { width: t.width, height: t.height, right: t.right },
      collapse: { width: c.width, height: c.height, left: c.left },
      icons: [ti.width, ti.height, ci.width, ci.height],
      gap: parseFloat(cs.gap),
      actualGap: c.left - t.right,
      position: cs.position,
      zIndex: parseInt(cs.zIndex, 10),
      toggleLabel: toggle.getAttribute('aria-label'),
      collapseLabel: collapse.getAttribute('aria-label'),
      pressed: toggle.getAttribute('aria-pressed'),
    };
  })()`);
  if (!controls) fail("A9: the dedicated focus/collapse actions or lyrics region are missing");
  if (controls.focusOpen) fail("A9: blank click or Enter/Space toggled lyrics focus");
  for (const button of [controls.toggle, controls.collapse]) {
    if (button.width !== 44 || button.height !== 44)
      fail(`A9: an immersive top action is ${button.width}×${button.height}px, expected 44×44`);
  }
  if (controls.icons.some((value) => value !== 20))
    fail(`A9: immersive action icons are not all 20×20 (${controls.icons.join(",")})`);
  if (controls.gap !== 2 || Math.abs(controls.actualGap - 2) > 0.01)
    fail(`A9: focus/collapse gap is ${controls.actualGap}px (CSS ${controls.gap}px), expected 2px`);
  if (controls.position !== "fixed" || controls.zIndex < 45)
    fail(`A9: portaled actions are not in top chrome (${controls.position}/z-${controls.zIndex})`);
  if (controls.toggleLabel !== "进入歌词专注模式" || controls.pressed !== "false")
    fail("A9: the dedicated focus button has the wrong idle name or pressed state");
  if (controls.collapseLabel !== "收起播放器")
    fail("A9: the collapse button name changed with lyrics focus state");

  // Keyboard focus must remain visible even though pointer idle hides the actions.
  await evalJs(`document.querySelector('#btn-collapse-immersive').focus()`);
  await cdp.call("Input.dispatchKeyEvent", {
    type: "keyDown",
    key: "Tab",
    code: "Tab",
    modifiers: 8,
    windowsVirtualKeyCode: 9,
  });
  await cdp.call("Input.dispatchKeyEvent", {
    type: "keyUp",
    key: "Tab",
    code: "Tab",
    modifiers: 8,
    windowsVirtualKeyCode: 9,
  });
  const keyboard = await evalJs(`(() => {
    const toggle = document.querySelector('#btn-toggle-lyrics-focus');
    const cs = getComputedStyle(toggle);
    return {
      active: document.activeElement?.id,
      focusVisible: toggle.matches(':focus-visible'),
      opacity: parseFloat(cs.opacity),
      outline: cs.outlineStyle,
      outlineWidth: parseFloat(cs.outlineWidth),
    };
  })()`);
  if (
    keyboard.active !== "btn-toggle-lyrics-focus" ||
    !keyboard.focusVisible ||
    keyboard.opacity !== 1 ||
    keyboard.outline === "none" ||
    keyboard.outlineWidth < 2
  )
    fail(
      `A9: the portaled focus button is not visibly keyboard focused (${JSON.stringify(keyboard)})`,
    );

  await evalJs(`document.querySelector('#btn-toggle-lyrics-focus').click()`);
  const painted = await waitFor(`(() => {
    if (!document.body.classList.contains('lyrics-focus-open')) return null;
    const popover = document.querySelector('[data-testid="immersive"]');
    const info = document.querySelector('[data-testid="immersive"] .now-playing-info');
    if (!popover || !info) return null;
    const cs = getComputedStyle(info);
    if (cs.display !== 'none' && (cs.visibility !== 'hidden' || parseFloat(cs.opacity) > 0.05))
      return null;
    if (parseFloat(getComputedStyle(popover).paddingBottom) < 100) return null;
    return true;
  })()`);
  if (!painted)
    fail("A9: focus never gave the surface to the lyrics while retaining the player bar's room");

  const layout = await evalJs(`(() => {
    const shown = (sel) => {
      const el = document.querySelector(sel);
      if (!el) return false;
      const cs = getComputedStyle(el);
      return cs.display !== 'none' && cs.visibility !== 'hidden' && parseFloat(cs.opacity) > 0.01 && el.getBoundingClientRect().height > 0;
    };
    const popover = document.querySelector('[data-testid="immersive"]');
    const lyrics = document.querySelector('[data-testid="immersive"] .lyrics');
    const toggle = document.querySelector('#btn-toggle-lyrics-focus');
    const cs = popover ? getComputedStyle(popover) : null;
    const contentHeight = popover && cs ? Math.round(popover.getBoundingClientRect().height - parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom)) : 0;
    return {
      focusOpen: document.body.classList.contains('lyrics-focus-open'),
      coverShown: shown('[data-testid="immersive"] .playing-cover'),
      infoShown: shown('[data-testid="immersive"] .now-playing-info'),
      labelShown: shown('[data-testid="immersive"] .lyrics-label'),
      lyricsHeight: lyrics ? Math.round(lyrics.getBoundingClientRect().height) : 0,
      contentHeight,
      bottomPadding: cs ? Math.round(parseFloat(cs.paddingBottom)) : 0,
      legacySurface: !!document.querySelector('.lyrics-focus'),
      currentLine: document.querySelector('[data-testid="immersive"] .lyric-line.is-current')?.textContent ?? '',
      lyricsFocused: document.activeElement === lyrics,
      toggleLabel: toggle.getAttribute('aria-label'),
      pressed: toggle.getAttribute('aria-pressed'),
      collapseLabel: document.querySelector('#btn-collapse-immersive').getAttribute('aria-label'),
    };
  })()`);
  if (!layout.focusOpen || !layout.lyricsFocused)
    fail("A9: entering focus did not focus the lyrics region and apply the focus layout");
  if (layout.coverShown || layout.infoShown || layout.labelShown)
    fail("A9: cover, metadata or a lyrics label is still painted in focus mode");
  if (layout.legacySurface) fail("A9: a second `.lyrics-focus` surface still renders");
  if (layout.contentHeight <= 0 || layout.lyricsHeight < layout.contentHeight * 0.9)
    fail(`A9: lyrics take ${layout.lyricsHeight}px of ${layout.contentHeight}px usable height`);
  if (layout.bottomPadding < 100)
    fail(`A9: focus left only ${layout.bottomPadding}px for the 常驻播放栏`);
  if (!layout.currentLine.includes(playing))
    fail(`A9: focus shows "${layout.currentLine}", not the playing song's lyrics ("${playing}")`);
  if (
    layout.toggleLabel !== "退出歌词专注模式" ||
    layout.pressed !== "true" ||
    layout.collapseLabel !== "收起播放器"
  )
    fail("A9: focused action names or aria-pressed are incorrect");

  const inFocus = await evalJs(`(() => {
    const lyrics = document.querySelector('[data-testid="immersive"] .lyrics');
    return lyrics ? { inlineMargin: /(^|;)\\s*margin-top/.test(lyrics.getAttribute('style') || '') } : null;
  })()`);
  if (!inFocus || inFocus.inlineMargin)
    fail("A9: the focused lyrics retained the ordinary metadata offset");

  await evalJs(
    `document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))`,
  );
  await assert(
    `document.body.classList.contains('lyrics-focus-open') && document.querySelector('[data-testid="immersive"]')?.getAttribute('data-phase') === 'open'`,
    "A9: Escape exited lyrics focus or started closing the immersive player",
  );

  await evalJs(`document.querySelector('[data-testid="queue-trigger"]').click()`);
  await waitFor(`!!document.querySelector('[data-testid="queue-panel"]')`);
  await evalJs(
    `document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))`,
  );
  await assert(
    `!document.querySelector('[data-testid="queue-panel"]') && document.body.classList.contains('lyrics-focus-open') && !!document.querySelector('[data-testid="immersive"]')`,
    "A9: Escape did not close the higher queue before the focused immersive surface",
  );

  await evalJs(`document.querySelector('#btn-toggle-lyrics-focus').click()`);
  await assert(
    `!document.body.classList.contains('lyrics-focus-open') && document.querySelector('#btn-toggle-lyrics-focus')?.getAttribute('aria-pressed') === 'false'`,
    "A9: the dedicated button did not restore ordinary layout",
  );
  await assertLyricsGapSettles("leaving lyrics focus", { evalJs, waitFor, sleep, fail });

  await evalJs(
    `document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))`,
  );
  if (!(await waitFor(`!document.querySelector('[data-testid="immersive"]')`, 3000)))
    fail("A9: ordinary-layout Escape did not close the player after the dedicated focus exit");

  await evalJs(`document.querySelector('[data-testid="now-playing-trigger"]').click()`);
  await waitFor(`!!document.querySelector('[data-testid="immersive"]')`);
  await assertLyricsGapSettles("reopening after the focus/Escape round trip", {
    evalJs,
    waitFor,
    sleep,
    fail,
  });
}
