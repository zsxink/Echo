/**
 * The icon set shared by the desktop chrome.
 *
 * Every glyph is the one the prototype draws inline (`docs/prototype/
 * echo-desktop-player.html`), reproduced here so the React tree can compose
 * them — same paths, same 1.8px stroke for line icons and `fill` for transport
 * controls. Sizing and colouring come from the parent selector in the stylesheet
 * (`.nav-item svg`, `.control svg`, …), exactly as in the prototype, so no icon
 * carries its own dimensions.
 *
 * Conventions (brand §6):
 *  - 1.8px stroked line icons for navigation and menus.
 *  - Solid filled icons for transport (play/pause/previous/next) so control
 *    semantics stay distinguishable at a glance.
 *  - The favorite heart is the only glyph with an independent red semantic; it
 *    is stroked when unset and filled when set.
 */

import type { ReactNode } from "react";

interface Glyph {
  /** Nodes rendered inside the `<svg>` (paths/circles/text). */
  readonly nodes: ReactNode;
  /** Solid icons fill with `currentColor` and draw no stroke. */
  readonly solid?: boolean;
  /** The brand mark is drawn on its own 32×32 grid. */
  readonly box?: string;
  readonly strokeWidth?: number;
}

const GLYPHS: Record<string, Glyph> = {
  // --- brand ---------------------------------------------------------------
  note: {
    box: "0 0 32 32",
    solid: true,
    nodes: (
      <path d="M16.3 6.25v12.1c-1.62-.94-3.7-1.28-5.65-.76-3.9 1.02-6.02 4.58-4.76 7.42 1.2 2.75 5.27 3.3 8.82 1.2 2.65-1.57 4.35-4.08 4.79-6.36V9.1c3.45-.3 5.95-1.7 7.2-4.05V1.45C24.6 4.14 21.05 5.75 16.3 6.25Z" />
    ),
  },

  // --- sidebar navigation --------------------------------------------------
  library: { nodes: <path d="M4 6h16M4 12h16M4 18h16" /> },
  recent: {
    nodes: (
      <>
        <path d="M3 12a9 9 0 1 0 3-6.7M3 4v5h5" />
        <path d="M12 7v5l3 2" />
      </>
    ),
  },
  heart: {
    nodes: (
      <path d="M20.8 4.6a5.4 5.4 0 0 0-7.6 0L12 5.8l-1.2-1.2a5.4 5.4 0 1 0-7.6 7.6L12 21l8.8-8.8a5.4 5.4 0 0 0 0-7.6Z" />
    ),
  },
  artist: {
    nodes: (
      <>
        <circle cx="12" cy="8" r="3.2" />
        <path d="M5 20c.7-3.4 3.2-5.1 7-5.1s6.3 1.7 7 5.1" />
      </>
    ),
  },
  album: {
    nodes: (
      <>
        <rect x="4" y="4" width="16" height="16" rx="2" />
        <circle cx="12" cy="12" r="3" />
      </>
    ),
  },
  plus: { nodes: <path d="M12 5v14M5 12h14" /> },
  settings: {
    nodes: (
      <>
        <circle cx="12" cy="12" r="3" />
        <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1 0 2.83 2 2 0 0 1-2.83 0l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-2 2 2 2 0 0 1-2-2v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83 0 2 2 0 0 1 0-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1-2-2 2 2 0 0 1 2-2h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 0-2.83 2 2 0 0 1 2.83 0l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 2-2 2 2 0 0 1 2 2v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 0 2 2 0 0 1 0 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 2 2 2 2 0 0 1-2 2h-.09a1.65 1.65 0 0 0-1.51 1z" />
      </>
    ),
  },
  sliders: {
    nodes: (
      <>
        <path d="M4 7h9m4 0h3M4 17h3m4 0h9" />
        <circle cx="15" cy="7" r="2" />
        <circle cx="9" cy="17" r="2" />
      </>
    ),
  },
  sync: {
    nodes: (
      <>
        <path d="M20 7v5h-5M4 17v-5h5" />
        <path d="M5.6 9A7 7 0 0 1 18 6l2 6M4 12l2 6a7 7 0 0 0 12.4-3" />
      </>
    ),
  },
  wifi: {
    nodes: (
      <>
        <path d="M2.5 8.8a15 15 0 0 1 19 0M5.5 12.3a10.5 10.5 0 0 1 13 0M8.6 15.8a5.5 5.5 0 0 1 6.8 0" />
        <circle cx="12" cy="19.3" r="1.1" fill="currentColor" stroke="none" />
      </>
    ),
  },
  cloud: {
    nodes: (
      <path d="M6.5 18.5a4.5 4.5 0 0 1-.7-8.94A5.5 5.5 0 0 1 16.6 8.5a4.8 4.8 0 0 1 .9 10H6.5Z" />
    ),
  },
  keyboard: {
    nodes: (
      <>
        <rect x="3" y="5" width="18" height="14" rx="2" />
        <path d="M7 9h.01M11 9h.01M15 9h.01M7 13h.01M11 13h.01M15 13h.01M8 16h8" />
      </>
    ),
  },
  info: {
    nodes: (
      <>
        <circle cx="12" cy="12" r="9" />
        <path d="M12 11v5M12 8h.01" />
      </>
    ),
  },
  upload: { nodes: <path d="M12 15V3m-4 4 4-4 4 4M4 15v5h16v-5" /> },
  // 标题栏导入入口：箭头穿入右侧门形（参考图样式），与 1.8px 线型规范一致。
  import: {
    nodes: (
      <>
        <path d="M14 4h4a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-4" />
        <path d="M3 12h11" />
        <path d="m10.5 8.5 3.5 3.5-3.5 3.5" />
      </>
    ),
  },
  // 标题栏设置入口：螺母形六角 + 中心圆（参考图样式）；侧边栏仍用齿轮 settings。
  settingsNut: {
    nodes: (
      <>
        <path d="M12 3l7.79 4.5v9L12 21l-7.79-4.5v-9L12 3Z" />
        <circle cx="12" cy="12" r="3" />
      </>
    ),
  },

  // --- topbar / toolbar ----------------------------------------------------
  search: {
    strokeWidth: 2,
    nodes: (
      <>
        <circle cx="11" cy="11" r="6" />
        <path d="m20 20-4.2-4.2" />
      </>
    ),
  },
  sort: {
    strokeWidth: 1.7,
    nodes: (
      <>
        <text x="2.6" y="9" fill="currentColor" stroke="none" fontSize="7" fontWeight="700">
          A
        </text>
        <text x="2.6" y="20" fill="currentColor" stroke="none" fontSize="7" fontWeight="700">
          Z
        </text>
        <path d="M14 4v15m-3-3 3 3 3-3" />
      </>
    ),
  },
  check: { strokeWidth: 2.4, nodes: <path d="m5 12 4.2 4.2L19 6.8" /> },
  checkCircle: {
    nodes: (
      <>
        <circle cx="12" cy="12" r="9" />
        <path d="m8 12 2.7 2.7L16.5 9" />
      </>
    ),
  },
  alertCircle: {
    nodes: (
      <>
        <circle cx="12" cy="12" r="9" />
        <path d="M12 7.5v5M12 16.5h.01" />
      </>
    ),
  },
  selectAll: {
    nodes: (
      <>
        <circle cx="5" cy="6" r="1" fill="currentColor" stroke="none" />
        <circle cx="5" cy="12" r="1" fill="currentColor" stroke="none" />
        <circle cx="5" cy="18" r="1" fill="currentColor" stroke="none" />
        <path d="M10 6h10M10 12h10M10 18h10" />
      </>
    ),
  },
  more: {
    solid: true,
    nodes: (
      <>
        <circle cx="5.5" cy="12" r="1.6" />
        <circle cx="12" cy="12" r="1.6" />
        <circle cx="18.5" cy="12" r="1.6" />
      </>
    ),
  },
  sidebar: { nodes: <path d="M6 5v14M12 5v14M18 5v14" /> },
  menu: { nodes: <path d="M4 6h16M4 12h16M4 18h16" /> },
  close: { nodes: <path d="m6 6 12 12M18 6 6 18" /> },
  // Windows 自绘窗口控件（issue #76）：原生 caption 按钮的线型复刻，仍走
  // 1.8px 规范。restore 是 maximize 的双框变体——前框偏移 2.5，与 Windows
  // 原生还原按钮的双矩形叠法一致。
  winMinimize: { nodes: <path d="M5 12h14" /> },
  winMaximize: { nodes: <rect x="6" y="6" width="12" height="12" rx="1.2" /> },
  winRestore: {
    nodes: (
      <>
        <rect x="8.5" y="4.5" width="11" height="11" rx="1.2" />
        <path d="M15.5 15.5v2.8a1.2 1.2 0 0 1-1.2 1.2H6.7a1.2 1.2 0 0 1-1.2-1.2V9.7a1.2 1.2 0 0 1 1.2-1.2h2.8" />
      </>
    ),
  },
  chevronUp: { strokeWidth: 2, nodes: <path d="m6 15 6-6 6 6" /> },
  chevronDown: { strokeWidth: 2, nodes: <path d="m6 9 6 6 6-6" /> },
  chevronLeft: { strokeWidth: 2, nodes: <path d="m14 6-6 6 6 6" /> },
  chevronRight: { strokeWidth: 2, nodes: <path d="m10 6 6 6-6 6" /> },
  textLines: { nodes: <path d="M4 6h16M4 11h16M4 16h10" /> },
  drag: { nodes: <path d="M4 9h16M4 15h16" /> },
  // 定位当前播放歌曲：一个靶心十字，结合"当前位置/回到此处"的语义（playlist-
  // search-locate-import 4.1）。原型没有此字形，故按既有 1.8px 线型规范绘制。
  locate: {
    nodes: (
      <>
        <circle cx="12" cy="12" r="7" />
        <circle cx="12" cy="12" r="2.4" />
        <path d="M12 2v3M12 19v3M2 12h3M19 12h3" />
      </>
    ),
  },

  // --- transport -----------------------------------------------------------
  // 传输控制用圆角三角形。圆角不是"内切圆角"——那是按切点距 = r/tan(θ/2) 反推
  // 半径，会把窄角（skip 的上下角）啃掉大半；这里是**固定切点距**，沿两边各收
  // 缩 2.2，弧半径由内角自动推出，形状才保得住。圆角会让尖端向内缩约 0.93/24
  // 网格，所以 x 坐标已做光学居中补偿。
  //
  // previous 是 next 的**严格水平镜像**：两者的 signed area 互为相反数
  // (±68.88)，镜像对的圆弧 sweep-flag 也相反（屏幕坐标下正面积 = 顺时针）。
  // 只改其中一条会让圆角往形状外侧凸、把三角啃出缺口。
  play: {
    solid: true,
    nodes: (
      <path d="M4.27 5.8A1.34 1.34 0 0 1 6.23 4.6L18.71 11A1.13 1.13 0 0 1 18.71 13L6.23 19.4A1.34 1.34 0 0 1 4.27 18.2L4.27 5.8Z" />
    ),
  },
  pause: {
    solid: true,
    nodes: (
      <>
        <rect x="5.76" y="3.6" width="5.07" height="16.8" rx="2.2" />
        <rect x="13.17" y="3.6" width="5.07" height="16.8" rx="2.2" />
      </>
    ),
  },
  previous: {
    solid: true,
    nodes: (
      <path d="M11.53 5.8A0.9 0.9 0 0 0 9.99 5.17L4.87 10.43A2.25 2.25 0 0 0 4.87 13.57L9.99 18.83A0.9 0.9 0 0 0 11.53 18.2L11.53 5.8ZM19.73 5.8A0.9 0.9 0 0 0 18.19 5.17L13.07 10.43A2.25 2.25 0 0 0 13.07 13.57L18.19 18.83A0.9 0.9 0 0 0 19.73 18.2L19.73 5.8Z" />
    ),
  },
  next: {
    solid: true,
    nodes: (
      <path d="M4.27 5.8A0.9 0.9 0 0 1 5.81 5.17L10.93 10.43A2.25 2.25 0 0 1 10.93 13.57L5.81 18.83A0.9 0.9 0 0 1 4.27 18.2L4.27 5.8ZM12.47 5.8A0.9 0.9 0 0 1 14.01 5.17L19.13 10.43A2.25 2.25 0 0 1 19.13 13.57L14.01 18.83A0.9 0.9 0 0 1 12.47 18.2L12.47 5.8Z" />
    ),
  },
  modeSequence: {
    nodes: (
      <>
        <path d="M17 3l3 3-3 3M20 6H9a5 5 0 0 0-5 5" />
        <path d="M7 21l-3-3 3-3M4 18h11a5 5 0 0 0 5-5" />
      </>
    ),
  },
  modeShuffle: {
    // 原型 playbackModes 的 shuffle 图标是唯一的实心曲线字形（sequence/single
    // 均为 1.8px 描边），照搬其 path —— 曲线交叉 + 实心箭头，不是描边直线。
    solid: true,
    nodes: (
      <path d="M3.5 6.5H6c2.22 0 3.42 1.72 4.77 3.48l1.05 1.37 1.16-1.42C14.3 8.3 15.5 6.5 17.72 6.5h1.48V4l3.3 3.5-3.3 3.5V8.5h-1.48c-1.24 0-2.1.9-3.28 2.42L13.22 12l1.22 1.58C15.62 15.1 16.48 16 17.72 16h1.48v-2.5l3.3 3.5-3.3 3.5V18h-1.48c-2.22 0-3.42-1.8-4.74-3.43l-1.16-1.44-1.05 1.38C9.42 16.28 8.22 18 6 18H3.5v-2H6c1.24 0 2.1-.9 3.28-2.42L10.5 12 9.28 10.42C8.1 8.9 7.24 8 6 8H3.5V6.5Z" />
    ),
  },
  modeRepeatOne: {
    nodes: (
      <>
        <path d="M17 3l3 3-3 3M20 6H9a5 5 0 0 0-5 5" />
        <path d="M7 21l-3-3 3-3M4 18h11a5 5 0 0 0 5-5" />
        <text x="9.4" y="15" fill="currentColor" stroke="none" fontSize="8" fontWeight="700">
          1
        </text>
      </>
    ),
  },
  volume: {
    nodes: (
      <>
        <path d="M4 10v4h4l5 4V6l-5 4H4z" />
        <path d="M17 9a4 4 0 0 1 0 6M19 6a8 8 0 0 1 0 12" />
      </>
    ),
  },
  volumeMuted: {
    nodes: (
      <>
        <path d="M4 10v4h4l5 4V6l-5 4H4z" />
        <path d="m16.5 9.5 5 5M21.5 9.5l-5 5" />
      </>
    ),
  },
  queue: {
    nodes: (
      <>
        <path d="M4 6h12M4 12h12M4 18h8" />
        <path d="m18 16 3 2-3 2v-4Z" />
      </>
    ),
  },

  // --- song menu / dialogs -------------------------------------------------
  playNext: {
    nodes: (
      <>
        <path d="M4 6h11M4 12h11M4 18h8" />
        <path d="m17 16 3 2-3 2v-4Z" />
      </>
    ),
  },
  folder: { nodes: <path d="M3 7h7l2 2h9v10H3z" /> },
  trash: {
    nodes: <path d="M5 7h14M10 11v5M14 11v5M8 7l1-3h6l1 3M7 7l1 13h8l1-13" />,
  },
  edit: { nodes: <path d="M4 16.5V20h3.5L18.7 8.8l-3.5-3.5L4 16.5ZM13.8 6.7l3.5 3.5" /> },
  camera: {
    nodes: (
      <>
        <path d="M4 8h3l2-2h6l2 2h3v10H4z" />
        <circle cx="12" cy="13" r="3" />
      </>
    ),
  },
};

export function Icon({
  name,
  filled = false,
  className,
}: {
  name: string;
  filled?: boolean;
  className?: string;
}) {
  const glyph = GLYPHS[name] ?? GLYPHS.library;
  const box = glyph.box ?? "0 0 24 24";
  const solid = glyph.solid || filled;
  return (
    <svg
      className={className ? `ic ${className}` : "ic"}
      viewBox={box}
      aria-hidden="true"
      fill={solid ? "currentColor" : "none"}
      stroke={solid ? "none" : "currentColor"}
      strokeWidth={solid ? undefined : (glyph.strokeWidth ?? 1.8)}
      strokeLinecap={solid ? undefined : "round"}
      strokeLinejoin={solid ? undefined : "round"}
    >
      {glyph.nodes}
    </svg>
  );
}
