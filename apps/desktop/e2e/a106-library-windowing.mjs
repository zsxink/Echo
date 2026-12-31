export async function assertLibraryWindowing({ cdp, goto, evalJs, waitFor, sleep, pass, fail }) {
  await cdp.call("Emulation.setDeviceMetricsOverride", {
    width: 1440,
    height: 900,
    deviceScaleFactor: 1,
    mobile: false,
  });

  try {
    await goto("library-50k");
    const ready = await waitFor(
      `window.__echoE2E__?.state.songs.length === 50000 && !!document.querySelector('[data-testid="song-list"] .track-row')`,
    );
    if (!ready) fail("50k: the configured mock library did not render its first window");

    const sample = (stage) =>
      evalJs(`(() => {
        const viewport = document.querySelector('[data-testid="song-list"]');
        if (!viewport) return null;
        const rows = [...viewport.querySelectorAll('.track-row')];
        const firstRow = rows[0];
        const lastRow = rows.at(-1);
        const firstCell = firstRow?.querySelector('td');
        return {
          stage: ${JSON.stringify(stage)},
          totalSongs: window.__echoE2E__.state.songs.length,
          totalLabel: document.querySelector('.library-total')?.textContent?.trim() ?? '',
          allSongCalls: window.__echoE2E__.calls.filter((name) => name === 'all_songs').length,
          scrollTop: Math.round(viewport.scrollTop),
          scrollHeight: Math.round(viewport.scrollHeight),
          clientHeight: Math.round(viewport.clientHeight),
          renderedRows: rows.length,
          rowHeight: firstCell ? Math.round(firstCell.getBoundingClientRect().height * 100) / 100 : 0,
          virtualSpacerPx: [...viewport.querySelectorAll('tr[aria-hidden="true"]')].reduce(
            (sum, row) => sum + (Number.parseFloat(row.style.height) || 0),
            0,
          ),
          firstSongId: firstRow?.getAttribute('data-song-id') ?? null,
          lastSongId: lastRow?.getAttribute('data-song-id') ?? null,
        };
      })()`);

    const checkSample = (value, label) => {
      if (!value) fail(`50k: ${label} has no song-list measurement`);
      if (value.totalSongs !== 50000 || !value.totalLabel.includes("50000")) {
        fail(`50k: ${label} does not expose the real total (${JSON.stringify(value)})`);
      }
      if (value.renderedRows < 1 || value.renderedRows > 64) {
        fail(`50k: ${label} materialized ${value.renderedRows} rows instead of a small window`);
      }
    };

    const initial = await sample("initial");
    checkSample(initial, "initial window");

    await evalJs(`(() => {
      const viewport = document.querySelector('[data-testid="song-list"]');
      viewport.scrollTop = Math.min(
        viewport.scrollHeight - viewport.clientHeight,
        viewport.clientHeight * 2,
      );
    })()`);
    await sleep(150);
    const middle = await sample("middle-of-loaded-pages");
    checkSample(middle, "scrolled window");
    if (middle.scrollTop <= initial.scrollTop || middle.firstSongId === initial.firstSongId) {
      fail(`50k: a real scroll did not replace the rendered window (${JSON.stringify(middle)})`);
    }

    const traversal = await evalJs(`(async () => {
      const viewport = document.querySelector('[data-testid="song-list"]');
      let steps = 0;
      let stagnant = 0;
      while (steps < 300) {
        const rows = [...viewport.querySelectorAll('.track-row')];
        if (rows.some((row) => row.getAttribute('data-song-id') === 'song-49999')) break;
        const previousHeight = viewport.scrollHeight;
        viewport.scrollTop = viewport.scrollHeight;
        await new Promise((resolve) => setTimeout(resolve, 35));
        steps += 1;
        stagnant = viewport.scrollHeight === previousHeight ? stagnant + 1 : 0;
        if (stagnant >= 12) break;
      }
      viewport.scrollTop = viewport.scrollHeight;
      await new Promise((resolve) => setTimeout(resolve, 100));
      return {
        steps,
        stagnant,
        complete: [...viewport.querySelectorAll('.track-row')].some(
          (row) => row.getAttribute('data-song-id') === 'song-49999',
        ),
      };
    })()`);
    if (!traversal?.complete) {
      fail(`50k: pagination did not reach song-49999 (${JSON.stringify(traversal)})`);
    }

    const final = await sample("last-page");
    checkSample(final, "last page");
    if (final.lastSongId !== "song-49999" || final.scrollTop < 1_000_000) {
      fail(`50k: the final window is not at the end of the library (${JSON.stringify(final)})`);
    }
    if (final.allSongCalls < 250) {
      fail(`50k: expected all 250 keyset pages, saw ${final.allSongCalls} all_songs calls`);
    }

    await evalJs(`document.querySelector('[data-testid="song-list"]').scrollTop = 0`);
    await sleep(150);
    const returnedTop = await sample("returned-to-top");
    checkSample(returnedTop, "return to top");
    if (returnedTop.scrollTop !== 0 || returnedTop.firstSongId !== "song-0") {
      fail(
        `50k: returning to the top did not restore the first UUID window (${JSON.stringify(returnedTop)})`,
      );
    }

    pass(
      `50k library real-scroll windowing ${JSON.stringify({ initial, middle, traversal, final, returnedTop })}`,
    );
  } finally {
    await cdp.call("Emulation.clearDeviceMetricsOverride");
  }
}
