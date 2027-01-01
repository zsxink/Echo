// A9: timerless reader holds in the real scroll containers. Manual scrollTo is
// instant and bypasses the probe; only the application's automatic `scrollTop`
// assignments increment __a9FollowWrites.

async function seek(evalJs, position) {
  await evalJs(`window.__echoE2E__.invoke("seek", { position: ${position} })`);
}

async function resetWrites(evalJs) {
  await evalJs(`window.__a9FollowWrites = []`);
}

async function writes(evalJs) {
  return evalJs(`(() => {
    const lyrics = document.querySelector('[data-testid="immersive"] .lyrics');
    return {
      values: window.__a9FollowWrites.slice(),
      scrollTop: lyrics.scrollTop,
      current: lyrics.querySelector('.lyric-line.is-current')?.getAttribute('data-line-idx'),
      resume: !!document.querySelector('.lyrics-resume') || document.body.innerText.includes('回到当前行'),
    };
  })()`);
}

function expectNoWrites(result, label, fail) {
  if (result.values.length !== 0)
    fail(
      `A9: ${label} caused ${result.values.length} automatic alignments (${result.values.join(",")})`,
    );
  if (result.resume) fail(`A9: ${label} exposed the removed resume action/countdown`);
}

function expectOneWrite(result, label, fail) {
  if (result.values.length !== 1)
    fail(
      `A9: ${label} caused ${result.values.length} automatic alignments, expected exactly one (${result.values.join(",")})`,
    );
  if (result.resume) fail(`A9: ${label} exposed the removed resume action/countdown`);
}

/** @param {{ cdp: {call: Function}, evalJs: Function, waitFor: Function, sleep: Function, fail: Function, playing: string }} t */
export async function assertLyricsFollowScenarios({ cdp, evalJs, waitFor, sleep, fail, playing }) {
  await evalJs(`document.querySelector('[data-testid="playerbar"] [aria-label="暂停"]')?.click()`);
  await waitFor(`!!document.querySelector('[data-testid="playerbar"] [aria-label="播放"]')`);
  await seek(evalJs, 65);
  await waitFor(
    `document.querySelector('[data-testid="immersive"] .lyric-line.is-current')?.getAttribute('data-line-idx') === '6'`,
  );

  const installed = await evalJs(`(() => {
    const lyrics = document.querySelector('[data-testid="immersive"] .lyrics');
    const descriptor = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollTop');
    if (!lyrics || !descriptor?.get || !descriptor?.set) return false;
    window.__a9FollowWrites = [];
    Object.defineProperty(lyrics, 'scrollTop', {
      configurable: true,
      get() { return descriptor.get.call(this); },
      set(value) {
        window.__a9FollowWrites.push(Number(value));
        descriptor.set.call(this, value);
      },
    });
    return lyrics.scrollHeight > lyrics.clientHeight;
  })()`);
  if (!installed) fail("A9: the lyrics viewport does not overflow or cannot be observed");
  if (!(await waitFor(`window.__a9FollowWrites.length > 0`, 3000)))
    fail("A9: the initial paused current line never aligned before the follow probe began");
  await sleep(600);
  await resetWrites(evalJs);

  const beforeSameLine = await evalJs(
    `document.querySelector('[data-testid="immersive"] .lyrics').scrollTop`,
  );
  await seek(evalJs, 68);
  await sleep(300);
  const sameLine = await writes(evalJs);
  expectNoWrites(sameLine, "same-line position progress", fail);
  if (sameLine.scrollTop !== beforeSameLine)
    fail(`A9: same-line progress moved the viewport (${beforeSameLine} → ${sameLine.scrollTop})`);

  await evalJs(`(() => {
    const lyrics = document.querySelector('[data-testid="immersive"] .lyrics');
    lyrics.dispatchEvent(new WheelEvent('wheel', { deltaY: 140, bubbles: true }));
    lyrics.scrollTo({ top: 140, behavior: 'instant' });
    window.__a9FollowWrites = [];
  })()`);
  await seek(evalJs, 69);
  await sleep(5200);
  const held = await writes(evalJs);
  expectNoWrites(held, "a reader hold beyond five seconds and a paused same-line seek", fail);
  if (held.current !== "6" || held.scrollTop !== 140)
    fail(
      `A9: the held viewport changed after five seconds (line ${held.current}, scrollTop ${held.scrollTop})`,
    );

  await seek(evalJs, 72);
  await waitFor(
    `document.querySelector('[data-testid="immersive"] .lyric-line.is-current')?.getAttribute('data-line-idx') === '7' && window.__a9FollowWrites.length > 0`,
  );
  await sleep(500);
  const nextLine = await writes(evalJs);
  expectOneWrite(nextLine, "the next current line", fail);
  await resetWrites(evalJs);
  await seek(evalJs, 75);
  await sleep(250);
  expectNoWrites(await writes(evalJs), "continued progress in the newly followed line", fail);

  // Set line zero before changing tracks: the index is identical across the
  // boundary, so only lyrics/track identity can resume this new reader hold.
  await seek(evalJs, 5);
  await waitFor(
    `document.querySelector('[data-testid="immersive"] .lyric-line.is-current')?.getAttribute('data-line-idx') === '0'`,
  );
  await sleep(500);
  await evalJs(`(() => {
    const lyrics = document.querySelector('[data-testid="immersive"] .lyrics');
    lyrics.focus();
    lyrics.dispatchEvent(new KeyboardEvent('keydown', { key: 'PageDown', bubbles: true }));
    lyrics.scrollTo({ top: 90, behavior: 'instant' });
    window.__a9FollowWrites = [];
  })()`);
  await seek(evalJs, 6);
  await sleep(250);
  expectNoWrites(await writes(evalJs), "the keyboard-held line", fail);
  const oldTitle = await evalJs(
    `document.querySelector('[data-testid="immersive"] .now-title').textContent`,
  );
  await evalJs(`document.querySelector('[data-testid="playerbar"] [aria-label="下一首"]').click()`);
  await waitFor(`(() => {
    const title = document.querySelector('[data-testid="immersive"] .now-title')?.textContent;
    const current = document.querySelector('[data-testid="immersive"] .lyric-line.is-current')?.getAttribute('data-line-idx');
    return title && title !== ${JSON.stringify(oldTitle)} && current === '0' && window.__a9FollowWrites.length > 0;
  })()`);
  await sleep(500);
  expectOneWrite(await writes(evalJs), "a track change at the same current-line index", fail);

  // At 761–980px the outer surface is also a reader scroller. Capture there,
  // hold both scroll positions beyond the removed timeout, then cross a line.
  await cdp.call("Emulation.setDeviceMetricsOverride", {
    width: 900,
    height: 800,
    deviceScaleFactor: 1,
    mobile: false,
  });
  await sleep(500);
  await seek(evalJs, 65);
  await waitFor(
    `document.querySelector('[data-testid="immersive"] .lyric-line.is-current')?.getAttribute('data-line-idx') === '6'`,
  );
  await sleep(500);
  await evalJs(`(() => {
    const surface = document.querySelector('[data-testid="immersive"]');
    const lyrics = surface.querySelector('.lyrics');
    surface.dispatchEvent(new WheelEvent('wheel', { deltaY: 100, bubbles: true }));
    surface.scrollTo({ top: 60, behavior: 'instant' });
    lyrics.scrollTo({ top: 160, behavior: 'instant' });
    window.__a9FollowWrites = [];
  })()`);
  await seek(evalJs, 68);
  await sleep(5100);
  const stackedHeld = await evalJs(`(() => {
    const surface = document.querySelector('[data-testid="immersive"]');
    const lyrics = surface.querySelector('.lyrics');
    return {
      values: window.__a9FollowWrites.slice(),
      surfaceTop: surface.scrollTop,
      lyricsTop: lyrics.scrollTop,
      resume: !!document.querySelector('.lyrics-resume'),
    };
  })()`);
  expectNoWrites(stackedHeld, "the outer-surface reader hold beyond five seconds", fail);
  if (stackedHeld.surfaceTop !== 60 || stackedHeld.lyricsTop !== 160)
    fail(
      `A9: stacked reader geometry moved during the hold (${stackedHeld.surfaceTop}/${stackedHeld.lyricsTop})`,
    );
  await seek(evalJs, 72);
  await waitFor(`window.__a9FollowWrites.length > 0`);
  await sleep(500);
  expectOneWrite(await writes(evalJs), "the stacked layout's next current line", fail);

  await cdp.call("Emulation.setDeviceMetricsOverride", {
    width: 1280,
    height: 800,
    deviceScaleFactor: 1,
    mobile: false,
  });
  await evalJs(`document.querySelector('[data-testid="playerbar"] [aria-label="上一首"]').click()`);
  await waitFor(
    `document.querySelector('[data-testid="immersive"] .now-title')?.textContent === ${JSON.stringify(playing)}`,
  );
  await seek(evalJs, 65);
  await waitFor(
    `document.querySelector('[data-testid="immersive"] .lyric-line.is-current')?.getAttribute('data-line-idx') === '6'`,
  );
  await evalJs(`document.querySelector('[data-testid="playerbar"] [aria-label="播放"]')?.click()`);
  await waitFor(`!!document.querySelector('[data-testid="playerbar"] [aria-label="暂停"]')`);
  await evalJs(`(() => {
    const lyrics = document.querySelector('[data-testid="immersive"] .lyrics');
    delete lyrics.scrollTop;
    delete window.__a9FollowWrites;
  })()`);
  await sleep(400);
}
