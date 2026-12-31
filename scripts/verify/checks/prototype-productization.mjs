#!/usr/bin/env node
// Requires Node >=22 (global WebSocket) and Chrome/Chromium at CHROME_PATH.

import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(fileURLToPath(new URL(".", import.meta.url)), "..", "..", "..");
const DOCUMENT_PATH = join(ROOT, "docs", "prototype", "echo-desktop-player.html");
const CHROME = process.env.CHROME_PATH || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const sleep = (ms) => new Promise((resolveSleep) => setTimeout(resolveSleep, ms));

class CDP {
  constructor(wsUrl, onEvent) {
    this.ws = new WebSocket(wsUrl);
    this.id = 0;
    this.pending = new Map();
    this.ws.addEventListener("message", (event) => {
      const data = JSON.parse(event.data);
      if (data.id && this.pending.has(data.id)) {
        const pending = this.pending.get(data.id);
        this.pending.delete(data.id);
        clearTimeout(pending.timer);
        if (data.error) pending.reject(new Error(JSON.stringify(data.error)));
        else pending.resolve(data.result);
      } else if (data.method) onEvent(data);
    });
  }

  async connect() {
    await new Promise((resolveConnect, reject) => {
      this.ws.addEventListener("open", resolveConnect, { once: true });
      this.ws.addEventListener("error", reject, { once: true });
    });
  }

  call(method, params = {}) {
    const id = ++this.id;
    this.ws.send(JSON.stringify({ id, method, params }));
    return new Promise((resolveCall, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`CDP timeout: ${method}`));
      }, 15000);
      this.pending.set(id, { resolve: resolveCall, reject, timer });
    });
  }

  close() {
    this.ws.close();
  }
}

async function main() {
  if (Number(process.versions.node.split(".")[0]) < 22) throw new Error("Node >=22 is required");
  if (!existsSync(CHROME)) throw new Error(`Chrome not found at ${CHROME}; set CHROME_PATH`);
  const html = readFileSync(DOCUMENT_PATH);
  const server = createServer((request, response) => {
    const path = new URL(request.url || "/", "http://127.0.0.1").pathname;
    if (path === "/" || path === "/echo-desktop-player.html") {
      response.setHeader("content-type", "text/html; charset=utf-8");
      response.end(html);
    } else if (path === "/favicon.ico") {
      response.statusCode = 204;
      response.end();
    } else {
      response.statusCode = 404;
      response.end("not found");
    }
  });
  await new Promise((resolveListen) => server.listen(0, "127.0.0.1", resolveListen));
  const base = `http://127.0.0.1:${server.address().port}`;
  const userData = mkdtempSync(join(tmpdir(), "echo-prototype-productization-"));
  const sandboxFlags = process.env.CHROME_NO_SANDBOX === "1" ? ["--no-sandbox"] : [];
  const chrome = spawn(CHROME, [
    "--headless=new",
    "--disable-gpu",
    ...sandboxFlags,
    "--no-first-run",
    "--no-default-browser-check",
    "--remote-debugging-port=0",
    `--user-data-dir=${userData}`,
    "about:blank",
  ], { stdio: "ignore" });
  let cdp;
  let assertions = 0;
  let passed = 0;
  let hashPassed = 0;
  const exceptions = [];
  const consoleErrors = [];

  try {
    let target;
    for (let attempt = 0; attempt < 100 && !target; attempt += 1) {
      await sleep(200);
      try {
        const activePort = readFileSync(join(userData, "DevToolsActivePort"), "utf8").split("\n")[0];
        const pages = await (await fetch(`http://127.0.0.1:${activePort}/json/list`)).json();
        target = pages.find((page) => page.type === "page");
      } catch {}
    }
    if (!target) throw new Error("Chrome DevTools endpoint did not become ready");
    cdp = new CDP(target.webSocketDebuggerUrl, (event) => {
      if (event.method === "Runtime.exceptionThrown") {
        exceptions.push(event.params.exceptionDetails?.exception?.description || event.params.exceptionDetails?.text || "unknown exception");
      }
      if (event.method === "Runtime.consoleAPICalled" && event.params.type === "error") {
        consoleErrors.push(event.params.args.map((arg) => arg.value ?? arg.description ?? "").join(" "));
      }
    });
    await cdp.connect();
    await cdp.call("Runtime.enable");
    await cdp.call("Page.enable");
    await cdp.call("Emulation.setDeviceMetricsOverride", {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false,
    });
    const browserVersion = await cdp.call("Browser.getVersion");
    process.stdout.write(`prototype-productization browser verification\n`);
    process.stdout.write(`date: ${new Date().toISOString()}\nnode: ${process.version}\nchrome: ${browserVersion.product}\n`);
    process.stdout.write(`document: docs/prototype/echo-desktop-player.html\ntransport: local HTTP + Chrome DevTools Protocol\n`);

    const evalJs = async (expression) => {
      const { result, exceptionDetails } = await cdp.call("Runtime.evaluate", {
        expression,
        awaitPromise: true,
        returnByValue: true,
      });
      if (exceptionDetails) {
        throw new Error(exceptionDetails.exception?.description || result?.description || "page evaluation failed");
      }
      return result?.value;
    };
    const waitFor = async (expression, timeout = 10000) => {
      const start = Date.now();
      for (;;) {
        const value = await evalJs(expression);
        if (value) return value;
        if (Date.now() - start >= timeout) throw new Error(`Timed out waiting for: ${expression}`);
        await sleep(100);
      }
    };
    const check = (condition, label) => {
      assertions += 1;
      if (!condition) {
        process.stdout.write(`  not ok: ${label}\n`);
        throw new Error(label);
      }
      passed += 1;
      process.stdout.write(`  ok: ${label}\n`);
    };
    const scenario = async (name, run) => {
      process.stdout.write(`scenario: ${name}\n`);
      const before = passed;
      await run();
      process.stdout.write(`scenario ok: ${name} (${passed - before} assertions)\n`);
    };
    let navigation = 0;
    const goto = async (path = "", { clearStorage = true, settle = 300 } = {}) => {
      if (clearStorage) {
        await cdp.call("Storage.clearDataForOrigin", { origin: base, storageTypes: "local_storage" });
      }
      const url = new URL(`/echo-desktop-player.html${path}`, base);
      url.searchParams.set("_productizationRun", String(++navigation));
      await cdp.call("Page.navigate", { url: url.href });
      await waitFor(`location.href === ${JSON.stringify(url.href)} && window.__echoProtoReady === true`, 15000);
      await sleep(settle);
    };
    const pointFor = async (selector, requireHit = true) => {
      const point = await evalJs(`(() => {
        const element = document.querySelector(${JSON.stringify(selector)});
        if (!element) return { error: "missing" };
        element.scrollIntoView({ block: "center", inline: "center" });
        const rect = element.getBoundingClientRect();
        const x = rect.left + rect.width / 2;
        const y = rect.top + rect.height / 2;
        const hit = document.elementFromPoint(x, y);
        return { x, y, hit: hit === element || element.contains(hit), rect: [rect.left, rect.top, rect.width, rect.height] };
      })()`);
      if ((requireHit && !point?.hit) || !point?.rect || point.rect[2] <= 0 || point.rect[3] <= 0) {
        throw new Error(`Click target is not visible or is covered: ${selector} ${JSON.stringify(point)}`);
      }
      return point;
    };
    const click = async (selector) => {
      const initial = await pointFor(selector, false);
      await cdp.call("Input.dispatchMouseEvent", { type: "mouseMoved", x: initial.x, y: initial.y });
      await sleep(50);
      const point = await pointFor(selector);
      await cdp.call("Input.dispatchMouseEvent", { type: "mousePressed", x: point.x, y: point.y, button: "left", clickCount: 1 });
      await cdp.call("Input.dispatchMouseEvent", { type: "mouseReleased", x: point.x, y: point.y, button: "left", clickCount: 1 });
      await sleep(80);
    };
    const keyCodes = { Escape: 27, Enter: 13, Space: 32, ArrowLeft: 37, ArrowRight: 39, Home: 36, End: 35 };
    const press = async (key) => {
      const code = key === "Space" ? "Space" : key;
      const value = key === "Space" ? " " : key;
      const windowsVirtualKeyCode = keyCodes[key];
      await cdp.call("Input.dispatchKeyEvent", { type: "rawKeyDown", key: value, code, windowsVirtualKeyCode });
      await cdp.call("Input.dispatchKeyEvent", { type: "keyUp", key: value, code, windowsVirtualKeyCode });
      await sleep(100);
    };
    const wheel = async (selector, deltaY) => {
      const point = await pointFor(selector);
      await cdp.call("Input.dispatchMouseEvent", { type: "mouseWheel", x: point.x, y: point.y, deltaX: 0, deltaY });
      await sleep(250);
    };

    await scenario("main shell and shared library tools", async () => {
      await goto("?player=paused");
      const shell = await evalJs(`(() => {
        const top = document.querySelector("#topbar").getBoundingClientRect();
        const search = document.querySelector("#search-field").getBoundingClientRect();
        const settings = document.querySelector("#topbar-settings").getBoundingClientRect();
        return {
          theme: document.documentElement.dataset.echoTheme,
          light: document.body.classList.contains("player-mode-light"),
          height: top.height,
          gap: settings.left - search.right,
          centerDelta: Math.abs((settings.top + settings.height / 2) - (search.top + search.height / 2)),
          forbidden: document.querySelectorAll("#topbar kbd, #topbar .import-button, .proto-strip-bar, #proto-bar, #proto-restore").length,
        };
      })()`);
      check(shell.theme === "echo-vinyl" && shell.light, "default appearance is vinyl + light");
      check(shell.height === 52, "workspace topbar is 52px");
      check(shell.gap >= 0 && shell.gap <= 16 && shell.centerDelta <= 2, "search and settings are adjacent on the right");
      check(shell.forbidden === 0, "topbar has no shortcut hint, import action, or prototype strip");
      check(await evalJs(`["#btn-select-mode", "#btn-sort", "#btn-locate", "#btn-import"].every((selector) => { const button = document.querySelector(".library-tools " + selector); return Boolean(button && button.getClientRects().length); })`), "shared tools render multi-select, sort, locate, and import");
      const views = ["all", "recent", "favorites", "playlist", "artists", "albums", "artist-detail", "album-detail"];
      for (const view of views) {
        await goto(`?player=paused&view=${view}`, { settle: 80 });
        const tools = await evalJs(`(() => {
          const button = document.querySelector(".library-tools #btn-import");
          return { visible: Boolean(button && button.getClientRects().length), topbarImport: Boolean(document.querySelector("#topbar .import-button")) };
        })()`);
        check(tools.visible && !tools.topbarImport, `${view}: import remains in shared tools, outside topbar`);
      }
    });

    await scenario("vinyl light and dark immersive surfaces", async () => {
      for (const [style, alphas] of [["light", [68, 56, 46, 38]], ["dark", [58, 46, 36, 28]]]) {
        await goto(`?theme=echo-vinyl&bg=${style}&player=paused#player`, { settle: 400 });
        const visual = await evalJs(`(() => {
          const stage = document.querySelector(".playing-cover");
          const ring = document.querySelector(".vinyl-ring");
          const arm = document.querySelector(".tonearm");
          const stageRect = stage.getBoundingClientRect();
          const ringRect = ring.getBoundingClientRect();
          const root = getComputedStyle(document.body);
          return {
            kind: document.querySelector("#immersive").dataset.artworkKind,
            mode: document.body.classList.contains("player-mode-${style}"),
            ratio: ringRect.width / stageRect.width,
            radius: getComputedStyle(ring).borderRadius,
            armTop: parseFloat(getComputedStyle(arm).top) / stageRect.height,
            alphas: [1, 2, 3, 4].map((index) => parseFloat(root.getPropertyValue("--lyric-alpha-" + index))),
          };
        })()`);
        check(visual.kind === "vinyl" && visual.mode, `${style}: vinyl surface and background class are active`);
        check(Math.abs(visual.ratio - 0.56) < 0.005 && visual.radius === "50%", `${style}: vinyl center artwork is 56% and circular`);
        check(Math.abs(visual.armTop + 0.21) < 0.005, `${style}: tonearm top is -21%`);
        check(JSON.stringify(visual.alphas) === JSON.stringify(alphas), `${style}: lyric distance alphas are ${alphas.join("/")}`);
      }
    });

    await scenario("square paused/playing scale and radius", async () => {
      await goto("?theme=echo-square&bg=light&player=paused#player", { settle: 400 });
      const readScale = `new DOMMatrixReadOnly(getComputedStyle(document.querySelector(".square-cover")).transform).a`;
      check(Math.abs((await evalJs(readScale)) - 0.82) < 0.002, "paused square scale is 82%");
      const style = await evalJs(`(() => { const css = getComputedStyle(document.querySelector(".square-cover")); return { radius: css.borderRadius, duration: css.transitionDuration, animation: css.animationName, tonearm: Boolean(document.querySelector(".tonearm")) }; })()`);
      check(style.radius === "24px", "square corner radius is 24px");
      check(style.duration.split(",").some((value) => parseFloat(value) === 0.22), "square transform transition is 220ms");
      check(style.animation === "none" && !style.tonearm, "square has no vinyl rotation or tonearm");
      const layout = `JSON.stringify(["#now-playing-info", "#lyrics-box", ".artwork-stage"].map((selector) => { const r = document.querySelector(selector).getBoundingClientRect(); return [r.x, r.y, r.width, r.height]; }))`;
      const before = await evalJs(layout);
      await click("#main-play");
      await waitFor(`Math.abs(${readScale} - 1) < 0.002`, 3000);
      check(Math.abs((await evalJs(readScale)) - 1) < 0.002, "playing square scale is 100%");
      check((await evalJs(layout)) === before, "play/pause scale does not change info, lyrics, or stage layout boxes");
    });

    await scenario("appearance module and local theme selection", async () => {
      await goto("?player=paused");
      await click("#topbar-settings");
      await click("#settings-tab-appearance");
      const cards = await evalJs(`Array.from(document.querySelectorAll("#settings-panel-appearance .theme-card")).map((card) => ({ id: card.dataset.echoThemeOption, selected: card.getAttribute("aria-pressed"), text: card.innerText }))`);
      check(cards.length === 2 && cards[0].id === "echo-vinyl" && cards[1].id === "echo-square", "appearance renders exactly vinyl and square cards");
      check(cards[0].selected === "true" && cards[0].text.includes("黑胶沉浸") && cards[1].text.includes("方寸律动"), "vinyl is initially selected with both product names visible");
      const forbidden = await evalJs(`(() => { const panel = document.querySelector("#settings-panel-appearance"); return { text: /新建主题|自定义|编辑|复制|重命名|删除|导入|导出|背景图片|深钴蓝|松石绿/.test(panel.innerText), fields: panel.querySelectorAll("input, textarea, select").length }; })()`);
      check(!forbidden.text && forbidden.fields === 0, "appearance has no editing, legacy theme, or field editor entry");
      await click('[data-echo-theme-option="echo-square"]');
      await waitFor(`document.documentElement.dataset.echoTheme === "echo-square"`);
      check((await evalJs(`localStorage.getItem("echo-proto-appearance-theme")`)) === "echo-square", "square selection is stored under the prototype appearance key");
      await goto("?player=paused", { clearStorage: false });
      check((await evalJs(`document.documentElement.dataset.echoTheme`)) === "echo-square", "square selection survives a fresh document load");
      await click("#topbar-settings");
      await click("#settings-tab-appearance");
      check((await evalJs(`document.querySelector('[data-echo-theme-option="echo-square"]').getAttribute("aria-pressed")`)) === "true", "restored square card exposes selected semantics");
      await click('[data-echo-theme-option="echo-vinyl"]');
      await waitFor(`document.documentElement.dataset.echoTheme === "echo-vinyl"`);
      check((await evalJs(`localStorage.getItem("echo-proto-appearance-theme")`)) === "echo-vinyl", "switching back to vinyl updates the stored selection");
    });

    await scenario("lyrics focus, Escape, and manual scroll follow rules", async () => {
      await goto("?theme=echo-vinyl&bg=light&player=paused#player", { settle: 400 });
      check(await evalJs(`Boolean(document.querySelector(".lyric-line.is-current"))`), "paused immersive open initializes the current lyric line");
      await click("#btn-toggle-lyrics-focus");
      await waitFor(`state.focusOpen && document.activeElement === document.querySelector("#lyrics-box")`);
      await sleep(250);
      const focus = await evalJs(`(() => { const button = document.querySelector("#btn-toggle-lyrics-focus"); return { label: button.getAttribute("aria-label"), pressed: button.getAttribute("aria-pressed"), body: document.body.classList.contains("lyrics-focus-open"), currentSize: parseFloat(getComputedStyle(document.querySelector(".lyric-line.is-current")).fontSize), ordinarySize: parseFloat(getComputedStyle(document.querySelector(".lyric-line:not(.is-current)")).fontSize) }; })()`);
      check(focus.label === "退出歌词专注模式" && focus.pressed === "true" && focus.body, "dedicated button enters focus and updates accessible state");
      check(focus.currentSize === 29 && focus.ordinarySize === 20, "focus lyrics use 29px current and 20px ordinary lines");
      for (let count = 1; count <= 2; count += 1) {
        await press("Escape");
        check(await evalJs(`state.focusOpen && state.immersiveOpen && document.body.classList.contains("player-mode-open")`), `Escape ${count} preserves lyrics focus and immersive player`);
      }
      await click("#btn-queue");
      await waitFor(`!document.querySelector("#queue-panel").hidden`);
      check(await evalJs(`parseFloat(getComputedStyle(document.querySelector("#queue-panel")).zIndex) > parseFloat(getComputedStyle(document.querySelector("#immersive")).zIndex)`), "queue overlays the immersive surface");
      await press("Escape");
      await waitFor(`document.querySelector("#queue-panel").hidden`);
      check(await evalJs(`state.focusOpen && state.immersiveOpen`), "closing the higher queue layer preserves lyrics focus");
      await evalJs(`state.position = currentLyricLines[5].t + 0.2; updateLyricTick(true);`);
      await sleep(150);
      const beforeWheel = await evalJs(`document.querySelector("#lyrics-box").scrollTop`);
      await wheel("#lyrics-box", 240);
      const afterWheel = await evalJs(`document.querySelector("#lyrics-box").scrollTop`);
      check(afterWheel !== beforeWheel, "real CDP wheel changes the lyrics reading position");
      check(await evalJs(`!document.querySelector(".lyrics-resume") && !document.body.innerText.includes("回到当前行")`), "manual scrolling exposes no resume button");
      const sameLine = await evalJs(`(() => { const box = document.querySelector("#lyrics-box"); const before = box.scrollTop; const index = currentLyricIdx; state.position = currentLyricLines[index].t + 0.8; updateLyricTick(); return { before, after: box.scrollTop, sameIndex: currentLyricIdx === index }; })()`);
      check(sameLine.sameIndex && sameLine.after === sameLine.before, "progress within one lyric line does not scroll again");
      const nextLine = await evalJs(`(() => { const box = document.querySelector("#lyrics-box"); const before = box.scrollTop; const index = currentLyricIdx; state.position = currentLyricLines[index + 1].t + 0.1; updateLyricTick(); return { before, after: box.scrollTop, advanced: currentLyricIdx === index + 1 }; })()`);
      check(nextLine.advanced && nextLine.after !== nextLine.before, "the next current lyric line restores automatic positioning once");
      const repeated = await evalJs(`(() => { const box = document.querySelector("#lyrics-box"); const before = box.scrollTop; updateLyricTick(); return { before, after: box.scrollTop }; })()`);
      check(repeated.after === repeated.before, "same-line updates after automatic positioning remain stationary");
    });

    await scenario("five settings modules and sync overview/details", async () => {
      await goto("?player=paused");
      await click("#topbar-settings");
      const tabs = await evalJs(`Array.from(document.querySelectorAll("#settings-nav [role=tab]")).map((tab) => [tab.id, tab.innerText])`);
      check(JSON.stringify(tabs) === JSON.stringify([["settings-tab-general", "通用"], ["settings-tab-appearance", "外观"], ["settings-tab-sync", "同步"], ["settings-tab-shortcuts", "快捷键"], ["settings-tab-about", "关于"]]), "settings exposes general, appearance, sync, shortcuts, and about");
      await press("ArrowRight");
      check(await evalJs(`state.settingsTab === "appearance" && document.querySelectorAll("#settings-scroll [role=tabpanel]").length === 1`), "ArrowRight switches one visible settings panel");
      await press("ArrowLeft");
      check(await evalJs(`state.settingsTab === "general"`), "ArrowLeft returns to general settings");
      check(await evalJs(`document.querySelector('[data-immersive-style="light"]').getAttribute("aria-checked") === "true"`), "general settings defaults to the light immersive background");
      await click('[data-immersive-style="dark"]');
      check(await evalJs(`state.immersiveStyle === "dark" && document.body.classList.contains("player-mode-dark") && localStorage.getItem("echo-proto-immersive-bg") === "dark"`), "dark background applies immediately and persists locally");
      await click('[data-immersive-style="light"]');
      await evalJs(`document.querySelector("#settings-tab-general").focus()`);
      await press("End");
      check(await evalJs(`state.settingsTab === "about" && document.querySelector("#settings-panel-about").innerText.includes("专注于本地音乐体验")`), "End opens the branded about module");
      await press("Home");
      check(await evalJs(`state.settingsTab === "general"`), "Home returns to the first settings module");
      await click("#settings-tab-shortcuts");
      check(await evalJs(`state.settingsTab === "shortcuts" && document.querySelector("#settings-panel-shortcuts").innerText.includes("播放")`), "shortcuts module renders playback shortcuts");
      await click("#settings-tab-sync");
      check(await evalJs(`document.querySelectorAll("#settings-panel-sync .sync-summary-card").length === 2 && !document.querySelector("#settings-panel-sync [data-os-act=syncNow]")`), "sync overview has exactly LAN and object-store cards without inline sync action");
      await click("#sync-card-lan");
      await waitFor(`Boolean(document.querySelector("#lan-detail-modal"))`);
      check(await evalJs(`!document.querySelector("#os-detail-modal") && document.querySelector("#lan-detail-title").textContent === "局域网同步" && parseFloat(getComputedStyle(document.querySelector("#lan-detail-modal")).zIndex) > parseFloat(getComputedStyle(document.querySelector("#settings-layer")).zIndex)`), "LAN detail opens alone above settings");
      await press("Escape");
      await waitFor(`!document.querySelector("#lan-detail-modal")`);
      check(await evalJs(`document.activeElement === document.querySelector("#sync-card-lan")`), "closing LAN detail restores focus to its overview card");
      await click("#sync-card-os");
      await waitFor(`Boolean(document.querySelector("#os-detail-modal"))`);
      check(await evalJs(`!document.querySelector("#lan-detail-modal") && document.querySelector("#os-detail-modal").innerText.includes("对象存储同步")`), "object-store detail opens without a simultaneous LAN detail");
      await press("Escape");
      await waitFor(`!document.querySelector("#os-detail-modal")`);
      check(await evalJs(`document.activeElement === document.querySelector("#sync-card-os")`), "closing object-store detail restores focus to its card");
      await press("Escape");
      await waitFor(`!document.querySelector("#settings-layer")`);
      check(await evalJs(`document.activeElement === document.querySelector("#topbar-settings")`), "closing settings restores focus to the topbar trigger");
    });

    const hashes = [
      ["#player", `state.immersiveOpen && !document.querySelector("#immersive").hidden`],
      ["#settings", `state.settingsOpen && state.settingsTab === "general"`],
      ["#settings-general", `state.settingsTab === "general" && Boolean(document.querySelector("#settings-panel-general"))`],
      ["#settings-appearance", `state.settingsTab === "appearance" && Boolean(document.querySelector("#settings-panel-appearance"))`],
      ["#settings-sync", `state.settingsTab === "sync" && document.querySelectorAll("#settings-panel-sync .sync-summary-card").length === 2`],
      ["#settings-shortcuts", `state.settingsTab === "shortcuts" && Boolean(document.querySelector("#settings-panel-shortcuts"))`],
      ["#settings-about", `state.settingsTab === "about" && Boolean(document.querySelector("#settings-panel-about"))`],
      ["#lan", `Boolean(document.querySelector("#lan-detail-modal")) && !document.querySelector("#os-detail-modal")`],
      ["#object-store", `Boolean(document.querySelector("#os-detail-modal")) && !document.querySelector("#lan-detail-modal")`],
      ["#object-config", `Boolean(document.querySelector("#os-detail-modal")) && Boolean(document.querySelector("#os-config-dialog"))`],
      ["#object-maint", `document.querySelectorAll("#os-detail-modal details.os-advanced-item").length > 0 && Array.from(document.querySelectorAll("#os-detail-modal details.os-advanced-item")).every((panel) => panel.open)`],
    ];
    await scenario("all registered hash deep links", async () => {
      for (const [hash, expression] of hashes) {
        await goto(`?player=paused${hash}`, { settle: 150 });
        check(await evalJs(`location.hash === ${JSON.stringify(hash)} && (${expression})`), `${hash} opens its registered destination`);
        hashPassed += 1;
      }
    });

    check(exceptions.length === 0, `Runtime.exceptionThrown count is zero (${exceptions.length})`);
    check(consoleErrors.length === 0, `console.error count is zero (${consoleErrors.length})`);
    process.stdout.write(`ok prototype-productization: ${passed}/${assertions} assertions passed; ${hashPassed}/${hashes.length} registered hash deep links; ${exceptions.length} JS exceptions; ${consoleErrors.length} console.error\n`);
  } finally {
    if (cdp) cdp.close();
    if (chrome.exitCode === null && chrome.signalCode === null) chrome.kill("SIGKILL");
    await Promise.race([
      new Promise((resolveExit) => {
        if (chrome.exitCode !== null || chrome.signalCode !== null) resolveExit();
        else chrome.once("exit", resolveExit);
      }),
      sleep(2000),
    ]);
    rmSync(userData, { recursive: true, force: true });
    server.closeAllConnections();
    await new Promise((resolveClose) => server.close(resolveClose));
    process.stdout.write(`cleanup: Chrome stopped; temporary profile and local HTTP server removed\n`);
    if (passed !== assertions || exceptions.length || consoleErrors.length) {
      process.stdout.write(`summary at stop: ${passed}/${assertions} assertions passed; ${exceptions.length} JS exceptions; ${consoleErrors.length} console.error\n`);
      for (const error of [...exceptions, ...consoleErrors]) process.stdout.write(`browser error: ${error}\n`);
    }
  }
}

main().catch((error) => {
  process.stderr.write(`FAIL prototype-productization: ${error.stack || error.message}\n`);
  process.exitCode = 1;
});
