#!/usr/bin/env node
// Keep the built-in theme guide tied to the declarations and executable commands.

import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { checkThemePerformanceEvidence } from "./theme-performance-evidence.mjs";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..", "..");
const DOC_PATH = join(ROOT, "docs", "theme-customization.md");
const DEFINITIONS_PATH = join(
  ROOT,
  "apps",
  "desktop",
  "src",
  "features",
  "settings",
  "themes",
  "definitions.ts",
);
const failures = [];
const notes = [];

function check(condition, message) {
  if (!condition) failures.push(message);
}

function read(relativePath) {
  const path = join(ROOT, relativePath);
  try {
    return readFileSync(path, "utf8");
  } catch (error) {
    failures.push(`cannot read ${relativePath}: ${error.message}`);
    return "";
  }
}

function includes(document, needle, label) {
  check(
    document.includes(needle),
    `${label}: missing ${JSON.stringify(needle)}`,
  );
}

function matches(source, pattern, label) {
  const match = source.match(pattern);
  check(match !== null, `${label}: pattern ${pattern} did not match`);
  return match;
}

function includesTableRow(document, cells, label) {
  const escape = (value) => value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const pattern = new RegExp(
    `\\|\\s*${cells.map(escape).join("\\s*\\|\\s*")}\\s*\\|`,
  );
  check(
    pattern.test(document),
    `${label}: missing table row ${JSON.stringify(cells)}`,
  );
}

check(existsSync(DOC_PATH), "docs/theme-customization.md does not exist");
const document = read("docs/theme-customization.md");
const types = read("apps/desktop/src/features/settings/themes/types.ts");
const registry = read("apps/desktop/src/features/settings/themes/registry.ts");
const registryTest = read(
  "apps/desktop/src/features/settings/themes/registry.test.ts",
);
const appearance = read(
  "apps/desktop/src/features/settings/appearance/appearance.ts",
);
const startDesktopApp = read("apps/desktop/src/app/startDesktopApp.tsx");
const tokenCalculator = read("apps/desktop/src/styles/themeTokens.ts");
const artworkPalette = read(
  "apps/desktop/src/features/player/artworkPalette.ts",
);
const artworkTint = read("apps/desktop/src/features/player/useArtworkTint.ts");
const tokensCss = read("apps/desktop/src/styles/tokens.css");
const playerCss = read("apps/desktop/src/styles/player.css");
const liveHostCss = read("apps/desktop/src/styles/live-host.css");
const lyricLine = read("apps/desktop/src/features/player/LyricLine.tsx");
const lyricLineProps = read(
  "apps/desktop/src/features/player/lyricLineProps.ts",
);
const lyricFillController = read(
  "apps/desktop/src/features/player/LyricFillController.ts",
);
const lyricGraphemes = read(
  "apps/desktop/src/features/player/lyricGraphemes.ts",
);
const syncedLyricsColumn = read(
  "apps/desktop/src/features/player/SyncedLyricsColumn.tsx",
);
const lyricsColumn = read("apps/desktop/src/features/player/LyricsColumn.tsx");
const lyricsFollow = read(
  "apps/desktop/src/features/player/useLyricsFollow.ts",
);
const overlays = read("apps/desktop/src/app/overlays.ts");
const immersiveArtwork = read(
  "apps/desktop/src/features/player/ImmersiveArtwork.tsx",
);
const immersivePlayer = read(
  "apps/desktop/src/features/player/ImmersivePlayer.tsx",
);
const prototype = read("docs/prototype/echo-desktop-player.html");
const rustAppearance = read(
  "crates/echo-desktop/src/platform/local_state/appearance.rs",
);
const rustDto = read("crates/echo-desktop/src/ipc/appearance.rs");
const rustCommands = read("apps/desktop/src-tauri/src/commands_appearance.rs");
const bridge = read("apps/desktop/src/bridge/index.ts");

let vinyl;
let square;
try {
  const definitions = await import(pathToFileURL(DEFINITIONS_PATH).href);
  vinyl = definitions.ECHO_VINYL;
  square = definitions.ECHO_SQUARE;
} catch (error) {
  failures.push(
    `cannot load definitions.ts with Node type stripping: ${error.message}`,
  );
}

if (vinyl && square) {
  const themes = [vinyl, square];
  const ids = themes.map((theme) => theme.id);
  check(
    ids.length === 2,
    `expected two built-in definitions, found ${ids.length}`,
  );
  check(
    new Set(ids).size === ids.length,
    `duplicate built-in IDs: ${ids.join(", ")}`,
  );

  const registryIds = matches(
    registry,
    /BUILT_IN_THEME_IDS\s*=\s*Object\.freeze\(\[([^\]]+)\]/,
    "registry IDs",
  );
  if (registryIds) {
    const actual = [...registryIds[1].matchAll(/"([^"]+)"/g)].map(
      (match) => match[1],
    );
    check(
      JSON.stringify(actual) === JSON.stringify(ids),
      `registry IDs ${JSON.stringify(actual)} do not match definitions ${JSON.stringify(ids)}`,
    );
  }
  for (const theme of themes) {
    includes(document, `\`${theme.id}\``, `theme ${theme.id} ID`);
    includes(document, theme.name, `theme ${theme.id} Chinese name`);
    includes(registry, `"${theme.id}": ECHO_`, `registry map for ${theme.id}`);
    includes(
      rustCommands,
      `"${theme.id}" =>`,
      `Rust command value for ${theme.id}`,
    );
    includes(
      rustDto,
      `'${theme.id}'`,
      `generated DTO projection for ${theme.id}`,
    );
  }

  const defaultTheme = matches(
    registry,
    /DEFAULT_THEME_ID:\s*ThemeId\s*=\s*"([^"]+)"/,
    "default theme",
  );
  if (defaultTheme) {
    check(
      defaultTheme[1] === vinyl.id,
      `default theme must be ${vinyl.id}, found ${defaultTheme[1]}`,
    );
    includes(
      document,
      `\`DEFAULT_THEME_ID = ${defaultTheme[1]}\``,
      "documented default theme",
    );
  }

  check(
    square.workspace === vinyl.workspace,
    "definitions no longer share the workspace object",
  );
  check(
    square.immersive.background === vinyl.immersive.background,
    "definitions no longer share the immersive background object",
  );
  check(
    square.lyrics === vinyl.lyrics,
    "definitions no longer share the lyrics object",
  );
  check(
    square.immersive.transition === vinyl.immersive.transition,
    "definitions no longer share the immersive transition object",
  );

  const squareArtwork = square.immersive.artwork;
  const vinylArtwork = vinyl.immersive.artwork;
  check(
    squareArtwork.kind === "square",
    `echo-square kind is ${squareArtwork.kind}`,
  );
  check(
    vinylArtwork.kind === "vinyl",
    `echo-vinyl kind is ${vinylArtwork.kind}`,
  );
  check(
    squareArtwork.size === "medium" && vinylArtwork.size === "medium",
    "artwork size must stay medium",
  );
  check(
    vinyl.workspace.scheme === "light",
    `workspace scheme is ${vinyl.workspace.scheme}`,
  );
  check(
    vinyl.immersive.background.mode === "artworkLight" &&
      square.immersive.background.mode === "artworkLight",
    "both built-ins must declare artworkLight",
  );

  includes(
    document,
    `${squareArtwork.cornerRadiusPx}px`,
    "square corner radius",
  );
  for (const state of ["playing", "paused", "stopped", "idle"]) {
    const percent = Math.round(squareArtwork.playbackScale[state] * 100);
    includes(document, `${percent}%`, `square ${state} scale`);
  }
  includesTableRow(
    document,
    [
      "`playbackScale.paused`",
      "1（100%）",
      `${squareArtwork.playbackScale.paused}（${Math.round(squareArtwork.playbackScale.paused * 100)}%）`,
    ],
    "square paused default row",
  );
  includesTableRow(
    document,
    [
      "`scaleTransition.durationMs`",
      "0ms",
      `${squareArtwork.scaleTransition.durationMs}ms`,
    ],
    "square scale transition row",
  );
  check(
    squareArtwork.scaleTransition.property === "transform",
    "square scale transition must use transform",
  );
  includes(document, "220ms `transform`", "transform-only square transition");
  includes(
    immersiveArtwork,
    "definition.playbackScale[currentPlaybackState]",
    "square playback-state scale consumption",
  );
  includes(
    immersiveArtwork,
    "definition.scaleTransition.durationMs",
    "square transition duration consumption",
  );
  includes(
    immersiveArtwork,
    "definition.scaleTransition.reducedMotionDurationMs",
    "square reduced-motion duration consumption",
  );
  includes(
    immersiveArtwork,
    "definition.cornerRadiusPx",
    "square corner radius consumption",
  );
  for (const size of ["small", "medium", "large"]) {
    includes(immersiveArtwork, `${size}:`, `artwork ${size} size mapping`);
    includes(
      playerCss,
      `.artwork-stage[data-artwork-size="${size}"]`,
      `artwork ${size} generated style`,
    );
  }

  const geometry = vinylArtwork.vinyl.geometry;
  includes(
    document,
    `封面 ${geometry.coverDiameterPercent}%`,
    "vinyl cover diameter",
  );
  includes(
    document,
    `\`inset: ${geometry.ringInsetPercent}%\``,
    "vinyl ring inset",
  );
  includes(document, `\`top: ${geometry.tonearmTopPercent}%\``, "tonearm top");
  check(
    geometry.coverDiameterPercent === 100 - geometry.ringInsetPercent * 2,
    "vinyl diameter and ring inset disagree",
  );
  includes(
    playerCss,
    `inset: ${geometry.ringInsetPercent}%;`,
    "production vinyl ring CSS",
  );
  includes(
    playerCss,
    `top: ${geometry.tonearmTopPercent}%;`,
    "production tonearm CSS",
  );
  includes(
    prototype,
    `inset: ${geometry.ringInsetPercent}%;`,
    "prototype vinyl ring CSS",
  );
  includes(
    prototype,
    `top: ${geometry.tonearmTopPercent}%;`,
    "prototype tonearm CSS",
  );
  const rotationSeconds = vinylArtwork.vinyl.rotation.durationMs / 1000;
  includes(document, `${rotationSeconds} 秒`, "vinyl rotation duration");
  includes(
    playerCss,
    `record-spin ${rotationSeconds}s linear infinite`,
    "production rotation CSS",
  );
  for (const [field, enabled] of Object.entries(vinylArtwork.vinyl.details)) {
    check(enabled === true, `vinyl detail ${field} is not enabled`);
    includes(
      document,
      `immersive.artwork.vinyl.details.${field}`,
      `vinyl detail ${field} docs`,
    );
  }
  includes(
    immersiveArtwork,
    "useAppearance().theme.immersive.artwork",
    "artwork declaration consumer",
  );
  for (const marker of [
    "definition.vinyl.geometry.ringInsetPercent",
    "definition.vinyl.geometry.tonearmTopPercent",
    "definition.vinyl.rotation.durationMs",
    "tonearm-counterweight",
    "tonearm-pivot-center",
    "tonearm-hub",
    "tonearm-cartridge",
    "tonearm-stylus",
  ]) {
    includes(immersiveArtwork, marker, `vinyl component structure ${marker}`);
  }
  check(
    !/inset:\s*15\.5%|\.now-playing-popover[^{]*\.ring\b|\.arm-path\b/.test(
      liveHostCss,
    ),
    "live host retains a legacy simplified vinyl implementation",
  );

  const lyrics = vinyl.lyrics;
  includes(
    document,
    `${lyrics.currentFontSizePx}px`,
    "current lyric font size",
  );
  includes(document, `${lyrics.fontSizePx}px`, "desktop lyric font size");
  includes(
    document,
    `${lyrics.compact.maxWidthPx}px`,
    "compact lyric breakpoint",
  );
  includes(
    document,
    `${lyrics.compact.fontSizePx}px`,
    "compact lyric font size",
  );
  includes(
    document,
    `${lyrics.compact.currentFontSizePx}px`,
    "compact current lyric font size",
  );
  includes(document, `${lyrics.focus.fontSizePx}px`, "focus lyric font size");
  includes(
    document,
    `${lyrics.focus.currentFontSizePx}px`,
    "focus current lyric font size",
  );
  includes(document, `${lyrics.fontWeight}`, "lyric font weight");
  includes(
    document,
    `${lyrics.currentFontWeight}`,
    "current lyric font weight",
  );
  for (const style of ["light", "dark"]) {
    includes(
      document,
      `${lyrics.distanceOpacityPercent[style].join("%/")}%`,
      `${style} distance opacity slash form`,
    );
    includes(
      document,
      lyrics.distanceOpacityPercent[style].join(", "),
      `${style} distance opacity array`,
    );
    includes(
      document,
      lyrics.edgeMaskStopsPercent[style].join(","),
      `${style} edge mask compact array`,
    );
  }
  includes(
    document,
    `${lyrics.hoverOpacityPercent}% 前景`,
    "lyric hover/focus opacity",
  );
  includes(
    document,
    `${lyrics.motion.styleTransitionMs}ms`,
    "lyric style transition",
  );
  includes(document, "`none`", "lyric fill none mode");
  includes(document, "`line`", "lyric fill line mode");
  includes(document, "`estimatedCharacters`", "estimated character fill mode");
  includes(document, "不是真实逐字/逐词时间戳", "estimated fill limitation");
  includes(document, "7.1 已交付", "delivered lyric visual status");
  includes(document, "7.2 已交付", "delivered lyric fill controller status");
  includes(
    document,
    "7.3 已交付",
    "delivered focus/follow state machine status",
  );
  includes(
    appearance,
    "root.dataset.lyricCurrentStyle = theme.lyrics.currentStyle",
    "semantic current-style publication",
  );
  includes(
    appearance,
    "root.dataset.lyricFill = theme.lyrics.fill",
    "semantic fill-mode publication",
  );
  includes(
    lyricLine,
    "data-lyric-distance={distance}",
    "bounded lyric distance attribute",
  );
  includes(
    lyricLine,
    'bridge.fireAndForget("seek", { position: line.seconds })',
    "whole-row seek contract",
  );
  includes(
    lyricLineProps,
    "left.distance === right.distance",
    "distance-aware memo comparator",
  );
  includes(
    lyricsColumn,
    "Math.min(Math.abs(idx - currentLineIdx), 4)",
    "symmetric clamped distance mapping",
  );
  includes(lyricLine, "aria-label={line.text}", "whole-row accessible name");
  includes(
    lyricLine,
    'className="lyric-text" aria-hidden="true"',
    "hidden visual lyric text",
  );
  includes(
    lyricsColumn,
    "new LyricFillController",
    "production lyric fill controller construction",
  );
  includes(
    lyricsColumn,
    'fillMode === "none"',
    "none mode bypasses controller construction",
  );
  includes(
    lyricsColumn,
    "fillControllerRef.current?.refresh(currentLineIdx)",
    "post-commit current-row refresh",
  );
  includes(
    lyricFillController,
    "this.ticker.subscribePosition(this.onPosition)",
    "shared position subscription",
  );
  includes(
    lyricFillController,
    "this.ticker.position()",
    "authoritative position refresh",
  );
  includes(
    lyricFillController,
    "segmentGraphemes(line.text)",
    "current-row grapheme expansion",
  );
  includes(
    lyricGraphemes,
    'new Intl.Segmenter(undefined, { granularity: "grapheme" })',
    "preferred grapheme segmenter",
  );
  includes(lyricGraphemes, "Array.from(text)", "code-point fallback");
  includes(immersivePlayer, "duration={duration}", "track duration forwarding");
  includes(
    immersivePlayer,
    "fillMode={theme.lyrics.fill}",
    "declared fill-mode forwarding",
  );
  includes(
    syncedLyricsColumn,
    "readonly duration: number",
    "low-frequency duration synchronization prop",
  );
  includes(
    syncedLyricsColumn,
    "readonly lyricsIdentity: string",
    "track identity boundary",
  );
  includes(
    syncedLyricsColumn,
    "onCurrentLineBoundary()",
    "line/lyrics/track boundary notification",
  );
  includes(
    immersivePlayer,
    'id="btn-toggle-lyrics-focus"',
    "dedicated focus button",
  );
  includes(
    immersivePlayer,
    'aria-label={ui.focusOpen ? "退出歌词专注模式" : "进入歌词专注模式"}',
    "exact focus button names",
  );
  includes(
    immersivePlayer,
    "aria-pressed={ui.focusOpen}",
    "focus pressed state",
  );
  includes(
    immersivePlayer,
    'aria-label="收起播放器"',
    "stable collapse button name",
  );
  includes(
    immersivePlayer,
    "escapeEnabled: !ui.focusOpen",
    "dynamic immersive Escape gate",
  );
  includes(
    lyricsColumn,
    'aria-label="歌词；点击歌词行可定位播放"',
    "reading-only region name",
  );
  includes(
    lyricsFollow,
    "readonly holdReaderPosition",
    "timerless reader hold API",
  );
  includes(
    lyricsFollow,
    "readonly resumeAtBoundary",
    "boundary-only follow resume API",
  );
  check(
    !overlays.includes("LyricsFocus"),
    "lyrics focus remains a separate overlay tier",
  );
  for (const legacy of [
    "setTimeout",
    "5000",
    "5_000",
    "pauseFollow",
    "resumeFollow",
  ]) {
    check(
      !lyricsFollow.includes(legacy),
      `timer-based lyric follow remains: ${legacy}`,
    );
  }
  for (const legacy of [
    "lyrics-resume",
    "onToggleFocus",
    "onResume",
    "展开歌词专注阅读",
  ]) {
    check(
      !lyricsColumn.includes(legacy),
      `legacy lyrics-column interaction remains: ${legacy}`,
    );
  }
  check(
    !liveHostCss.includes(".lyrics-resume"),
    "legacy resume-action CSS remains",
  );
  includes(
    playerCss,
    'html[data-lyric-fill="line"] .lyric-line.is-current',
    "whole-line fill visual CSS",
  );
  for (const distance of [1, 2, 3, 4]) {
    includes(
      playerCss,
      `.lyric-line[data-lyric-distance="${distance}"]`,
      `distance ${distance} CSS mapping`,
    );
  }
  check(
    !/\.lyric-line\[data-lyric-distance="(?:[05-9]|\d{2,})"\]/.test(playerCss),
    "lyric distance CSS is not limited to 1/2/3/4+",
  );
  for (const legacy of [
    "font-weight: 650",
    "line-height: 2.25",
    "line-height: 2.4",
    "font-size: clamp(var(--text-lg)",
  ]) {
    check(
      !liveHostCss.includes(legacy),
      `live host retains fixed lyric typography: ${legacy}`,
    );
  }

  const sharedValues = [
    ...Object.values(vinyl.workspace.colors),
    vinyl.workspace.background.color,
    ...Object.values(vinyl.workspace.material.overlays),
    ...Object.values(vinyl.workspace.material.shadows),
    vinyl.immersive.background.fixed.color,
    ...Object.values(vinyl.immersive.background.fallbackPalettes.light),
    ...Object.values(vinyl.immersive.background.fallbackPalettes.dark),
    vinyl.immersive.transition.easing,
  ];
  for (const value of sharedValues)
    includes(document, String(value), "shared default value");
  includes(
    document,
    `${vinyl.workspace.material.sidebarAccentMixPercent}%`,
    "sidebar accent mix",
  );
  const blur = vinyl.workspace.material.blurPx;
  includes(
    document,
    `${blur.menu} / ${blur.panel} / ${blur.playerBar} / ${blur.modal}px`,
    "material blur defaults",
  );
  includes(
    document,
    `${vinyl.immersive.transition.enterDurationMs}ms / ${vinyl.immersive.transition.exitDurationMs}ms / ${vinyl.immersive.transition.reducedMotionDurationMs}ms`,
    "immersive transition defaults",
  );
}

const requiredPathsMatch = matches(
  registryTest,
  /const REQUIRED_DEFINITION_PATHS = \[([\s\S]*?)\] as const;/,
  "required definition paths",
);
const vinylPaths = [
  "immersive.artwork.vinyl.geometry.coverDiameterPercent",
  "immersive.artwork.vinyl.geometry.ringInsetPercent",
  "immersive.artwork.vinyl.geometry.tonearmTopPercent",
  "immersive.artwork.vinyl.details.concentricGrooves",
  "immersive.artwork.vinyl.details.trackSeparators",
  "immersive.artwork.vinyl.details.rim",
  "immersive.artwork.vinyl.details.sectorReflection",
  "immersive.artwork.vinyl.details.metallicTonearm",
  "immersive.artwork.vinyl.rotation.durationMs",
  "immersive.artwork.vinyl.rotation.playbackOnly",
  "immersive.artwork.vinyl.rotation.reducedMotion",
];
const requiredPaths = requiredPathsMatch
  ? [...requiredPathsMatch[1].matchAll(/"([^"]+)"/g)].map((match) => match[1])
  : [];
for (const path of [...requiredPaths, ...vinylPaths]) {
  includes(document, `\`${path}\``, `complete field mapping ${path}`);
  const leaf = path.split(".").at(-1);
  if (path.startsWith("immersive.artwork.playbackScale.")) {
    includes(
      types,
      `ArtworkPlaybackState =`,
      `playback state union for ${path}`,
    );
    includes(types, `"${leaf}"`, `playback state value for ${path}`);
  } else {
    includes(types, `readonly ${leaf}`, `types.ts field for ${path}`);
  }
}
notes.push(`${requiredPaths.length + vinylPaths.length} definition paths`);

for (const match of tokenCalculator.matchAll(/"(--[a-z0-9-]+)"\s*:/g)) {
  includes(document, `\`${match[1]}\``, "calculated token documentation");
}
for (const variant of ["light", "dark"]) {
  includes(
    artworkPalette,
    `readonly ${variant}: CalculatedImmersivePalette;`,
    `${variant} artwork palette type`,
  );
  matches(
    artworkPalette,
    new RegExp(
      `${variant}:\\s*calculateArtworkPalette\\(\\s*primary,\\s*secondary,\\s*"${variant}",\\s*neutral,?\\s*\\)`,
    ),
    `${variant} shared artwork calculation`,
  );
}
includes(
  artworkPalette,
  "const cache = new Map<string, ArtworkPalette>();",
  "cover-key cache stores both variants",
);
includes(
  artworkPalette,
  'image.crossOrigin = "anonymous";',
  "origin-clean artwork request",
);
includes(
  artworkTint,
  "const { theme, immersiveBackgroundStyle } = useAppearance();",
  "single Provider background declaration and preference consumer",
);
includes(
  artworkTint,
  'if (mode === "fixed")',
  "fixed mode bypasses artwork requests",
);
includes(
  artworkTint,
  "artworkPalettes?.[immersiveBackgroundStyle]",
  "independent preference selects the loaded variant",
);
includes(
  artworkTint,
  "[key, url, pending, mode]",
  "preference changes do not reload artwork",
);
includes(
  artworkTint,
  'return mode === "fixed" ? null : resolution.palettes;',
  "complete artwork hook palette return value",
);
for (const className of ["player-mode-light", "player-mode-dark"]) {
  includes(immersivePlayer, className, `immersive body class ${className}`);
}
includes(
  liveHostCss,
  "var(--player-glow-2)",
  "production immersive second glow",
);
includes(
  document,
  "同一组像素只做一次 Wu 量化",
  "documented single quantization",
);
includes(document, "失败不缓存", "documented successful-only cache");
for (const token of [
  "--danger",
  "--success",
  "--warn",
  "--favorite-fg",
  "--quality-",
  "--focus-ring",
  "--surface-warm",
]) {
  includes(tokensCss, token, `semantic token source ${token}`);
  includes(document, `\`${token}`, `semantic token documentation ${token}`);
}

for (const heading of [
  "## 2. 架构与数据流",
  "## 3. `BuiltInThemeDefinition` 完整字段对照",
  "## 4. 双主题真实默认值",
  "## 5. 背景偏好不是主题编辑",
  "## 7. 歌词扫色、层级与 ARIA",
  "## 6. 封面形态与黑胶结构",
  "## 9. 增加一套内置主题的可执行步骤",
  "## 10. 对比度、性能与兼容约束",
  "## 11. 可执行测试清单",
  "## 12. 后续编辑能力扩展建议",
]) {
  includes(document, heading, "required section");
}
for (const required of [
  "BuiltInThemeDefinition（definitions.ts，深冻结完整值对象）",
  "registry.ts",
  "startDesktopApp 首屏恢复 + AppearanceProvider",
  "calculateThemeTokens(theme, immersiveBackgroundStyle)",
  "applyAppearanceToDocument",
  "typed IPC",
  "DesktopStateStore.appearance",
  "appearance://changed",
  "echo-core` **没有主题",
  "当前实现",
  "后续接入",
  "ImmersiveArtwork",
  "LyricFillController",
  "6.x",
  "7.x",
  "7.1 已交付",
  "7.2 已交付 `LyricFillController`",
  "7.3 已交付",
  "7.4 已交付",
  "默认 `light`",
  "不属于主题编辑",
  "不等于启用此字段",
  "没有背景图片选择",
  "没有这些 UI、主题资产协议、完整定义持久化或跨设备同步承诺",
  "独立 change",
  "revision",
  "草稿",
  "4.5:1",
  "3:1",
  'aria-hidden="true"',
  "整行 `aria-label={line.text}`",
  "Intl.Segmenter",
  "Array.from",
  "prefers-reduced-motion",
  "macOS、Windows、Linux",
  "不能只改一个数组",
]) {
  includes(
    document,
    required,
    "required architecture/status/boundary statement",
  );
}
includes(document, "./prototype/echo-modern-ui.md", "modern prototype link");
includes(
  document,
  "6.2 已交付",
  "current ImmersiveArtwork implementation status",
);
includes(
  document,
  "6.3 已交付",
  "current shared player background implementation status",
);
includes(
  document,
  "6.4 已交付 `immersiveGeometrySignature`",
  "current appearance-aware geometry implementation status",
);
check(
  !document.includes("6.4 的形态感知几何重测，以及 7.x"),
  "appearance-aware geometry remains listed as future work",
);
check(
  !document.includes("仅 7.4") &&
    !document.includes("7.4 仍需") &&
    !document.includes("不宣称 7.4"),
  "theme guide still lists delivered task 7.4 as pending",
);
check(
  !document.includes("当前生产尚无此控制器") &&
    !document.includes("7.2 的目标实现") &&
    !document.includes("7.1 不启动填色") &&
    !document.includes("7.2 控制器才"),
  "theme guide still describes the lyric fill controller as future work",
);
includes(
  document,
  "fixed gradient 当前**不消费也不发布 `fixed.css`**",
  "fixed gradient safe fallback boundary",
);
for (const legacy of [
  "当前区域点击专注",
  "当前仍采用歌词区域切换专注",
  "7.3 后续接入",
  "这些目标不能用于描述当前生产行为",
  "区域专注名称的调整属于 7.3",
]) {
  check(
    !document.includes(legacy),
    `theme guide keeps pre-7.3 interaction status: ${legacy}`,
  );
}
check(
  !document.includes("生产 hook 仍固定发布浅色") &&
    !document.includes("背景风格选择和 `fixed` 跳过像素读取由 6.3 完成") &&
    !document.includes("当前生产仅把 `light` 发布到"),
  "theme guide still describes shared player backgrounds as future work",
);
check(
  !document.includes("6.2 的 `ImmersiveArtwork`，") &&
    !document.includes("生产沉浸封面的 82% ↔ 100% 律动属于 6.2") &&
    !document.includes("后续 `ImmersiveArtwork` 统一渲染"),
  "theme guide still describes ImmersiveArtwork as future work",
);
includes(
  document,
  "docs/prototype/echo-modern-ui.md",
  "modern prototype repository path",
);
includes(
  document,
  "./prototype/echo-desktop-player.html",
  "product prototype link",
);
includes(
  startDesktopApp,
  "restoreAppearance()",
  "first-screen appearance restore implementation",
);
includes(
  startDesktopApp,
  "applyAppearanceToDocument(appearance)",
  "first-screen token implementation",
);
includes(
  bridge,
  "get_appearance_state: EmptyArgs",
  "typed get appearance command",
);
includes(
  bridge,
  "set_appearance_theme: [args: { themeId: AppearanceThemeId }]",
  "typed theme command",
);
includes(
  bridge,
  "set_immersive_background_style: [args: { style: ImmersiveBackgroundStyle }]",
  "typed background command",
);
includes(
  rustAppearance,
  "pub const APPEARANCE_SCHEMA_VERSION: u32 = 1",
  "Rust appearance v1 slot",
);
matches(
  appearance,
  /DEFAULT_IMMERSIVE_BACKGROUND_STYLE:\s*ImmersiveBackgroundStyle\s*=\s*"light"/,
  "frontend light background default",
);
includes(document, "默认 `light`", "light background default documentation");

const rootPackage = JSON.parse(read("package.json") || "{}");
const desktopPackage = JSON.parse(read("apps/desktop/package.json") || "{}");
const cargoManifests = [
  join(ROOT, "apps", "desktop", "src-tauri", "Cargo.toml"),
  ...readdirSync(join(ROOT, "crates"), { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => join(ROOT, "crates", entry.name, "Cargo.toml")),
];
const cargoPackages = new Map();
for (const manifest of cargoManifests) {
  if (!existsSync(manifest)) continue;
  const name = readFileSync(manifest, "utf8").match(
    /^name\s*=\s*"([^"]+)"/m,
  )?.[1];
  if (name) cargoPackages.set(name, manifest);
}

function validateCommand(command) {
  if (command.startsWith("node ")) {
    const script = command.split(/\s+/)[1];
    check(
      script && existsSync(join(ROOT, script)),
      `command target does not exist: ${command}`,
    );
    return;
  }
  if (command.startsWith("cargo test -p ")) {
    const packageName = command.split(/\s+/)[3];
    check(
      cargoPackages.has(packageName),
      `Cargo package does not exist: ${command}`,
    );
    return;
  }
  if (
    command ===
    "pnpm exec openspec validate modernize-desktop-ui-and-themes --strict"
  ) {
    check(
      Boolean(rootPackage.devDependencies?.["@fission-ai/openspec"]),
      "OpenSpec is not declared in the root package",
    );
    check(
      existsSync(
        join(
          ROOT,
          "openspec",
          "changes",
          "modernize-desktop-ui-and-themes",
          "tasks.md",
        ),
      ),
      "OpenSpec change does not exist",
    );
    return;
  }
  if (command.startsWith("pnpm --dir apps/desktop ")) {
    const rest = command.slice("pnpm --dir apps/desktop ".length);
    if (rest.startsWith("exec vitest run ")) {
      const paths = rest.slice("exec vitest run ".length).trim().split(/\s+/);
      check(
        paths.length > 0 && paths[0],
        "focused Vitest command has no paths",
      );
      for (const path of paths) {
        check(
          existsSync(join(ROOT, "apps", "desktop", path)),
          `focused Vitest path does not exist: ${path}`,
        );
      }
      return;
    }
    const script = rest.split(/\s+/)[0];
    check(
      Boolean(desktopPackage.scripts?.[script]),
      `apps/desktop package script '${script}' does not exist: ${command}`,
    );
    if (script === "test") {
      const paths = rest.split(" -- ")[1]?.split(/\s+/) ?? [];
      check(
        paths.length > 0,
        `desktop test command has no test paths: ${command}`,
      );
      for (const path of paths) {
        check(
          existsSync(join(ROOT, "apps", "desktop", path)),
          `desktop test path does not exist: ${path}`,
        );
      }
    }
    return;
  }
  if (command.startsWith("pnpm ")) {
    const script = command.split(/\s+/)[1];
    check(
      Boolean(rootPackage.scripts?.[script]),
      `root package script does not exist: ${command}`,
    );
    return;
  }
  failures.push(`unrecognized documentation command: ${command}`);
}

const commands = [];
for (const block of document.matchAll(/```sh\n([\s\S]*?)```/g)) {
  for (const line of block[1].split("\n")) {
    const command = line.trim();
    if (command && !command.startsWith("#")) commands.push(command);
  }
}
check(commands.length > 0, "no executable sh commands found in the guide");
for (const command of commands) validateCommand(command);
notes.push(`${commands.length} executable commands`);
checkThemePerformanceEvidence(ROOT, document, check, includes);

if (failures.length) {
  process.stderr.write(`FAIL theme docs: ${failures.length} problem(s)\n`);
  for (const failure of failures) process.stderr.write(`- ${failure}\n`);
  process.exitCode = 1;
} else {
  process.stdout.write(
    "ok theme docs: IDs, names, defaults, tokens, prototype geometry and current/future boundaries match the implementation\n",
  );
  process.stdout.write(
    `ok theme docs: ${notes.join("; ")} verified against package scripts and repository files\n`,
  );
}
