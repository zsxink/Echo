import type {
  BuiltInThemeDefinition,
  ImmersiveBackgroundDefinition,
  ImmersiveTransition,
  LyricsDefinition,
  WorkspaceDefinition,
} from "./types";

const SHARED_WORKSPACE = {
  scheme: "light",
  colors: {
    background: "#ffffff",
    surface: "#f5f4f3",
    sidebar: "#f7f6f5",
    foreground: "oklch(0.22 0.008 20)",
    muted: "oklch(0.495 0.01 20)",
    accent: "oklch(0.565 0.205 19.38)",
    border: "#dcd7d8",
  },
  background: {
    kind: "solid",
    color: "#ffffff",
  },
  material: {
    sidebarAccentMixPercent: 1.2,
    overlays: {
      menu: "rgba(255, 255, 255, 0.98)",
      panel: "rgba(255, 255, 255, 0.97)",
      scrim: "rgba(24, 18, 22, 0.36)",
      toast: "rgba(32, 28, 31, 0.95)",
      toastForeground: "#ffffff",
    },
    blurPx: {
      menu: 20,
      panel: 28,
      playerBar: 24,
      modal: 10,
    },
    shadows: {
      menu: "0 16px 40px -10px rgba(26, 18, 22, 0.16), 0 3px 10px rgba(26, 18, 22, 0.06)",
      modal: "0 34px 80px -18px rgba(20, 12, 18, 0.34), 0 6px 20px rgba(20, 12, 18, 0.10)",
      control: "0 1px 4px rgba(24, 16, 20, 0.10)",
    },
  },
} satisfies WorkspaceDefinition;

const SHARED_IMMERSIVE_BACKGROUND = {
  mode: "artworkLight",
  fixed: {
    kind: "solid",
    color: "#f7f4f2",
  },
  fallbackPalettes: {
    light: {
      background: "#f7f4f2",
      glow: "#efe7e2",
      glow2: "#f3ebe8",
      tint: "#b8483a",
      on: "#2e2024",
    },
    dark: {
      background: "#1b171b",
      glow: "#2d252d",
      glow2: "#33262a",
      tint: "#d97762",
      on: "#f6f0f2",
    },
  },
} satisfies ImmersiveBackgroundDefinition;

const SHARED_IMMERSIVE_TRANSITION = {
  enterDurationMs: 220,
  exitDurationMs: 180,
  reducedMotionDurationMs: 0,
  easing: "cubic-bezier(0.2, 0, 0, 1)",
} satisfies ImmersiveTransition;

const SHARED_LYRICS = {
  fontSizePx: 18.5,
  lineHeight: 1.45,
  alignment: "start",
  currentStyle: "boldLarger",
  fontWeight: 500,
  currentFontSizePx: 24,
  currentFontWeight: 750,
  compact: {
    maxWidthPx: 1100,
    fontSizePx: 17.5,
    currentFontSizePx: 22.5,
  },
  focus: {
    fontSizePx: 20,
    currentFontSizePx: 29,
  },
  distanceFade: true,
  distanceOpacityPercent: {
    light: [68, 56, 46, 38],
    dark: [58, 46, 36, 28],
  },
  hoverOpacityPercent: 100,
  edgeFade: true,
  edgeMaskStopsPercent: {
    light: [0, 16, 82, 100],
    dark: [0, 14, 84, 100],
  },
  fill: "estimatedCharacters",
  motion: {
    styleTransitionMs: 240,
    fillTransitionMs: 240,
    fillEasing: "linear",
    reducedMotion: {
      transitionMs: 0,
      preserveFillProgress: true,
      preserveCurrentLineAlignment: true,
      smoothScroll: false,
    },
  },
} satisfies LyricsDefinition;

function deepFreeze<T>(value: T): T {
  if (typeof value !== "object" || value === null || Object.isFrozen(value)) return value;
  for (const nested of Object.values(value)) deepFreeze(nested);
  Object.freeze(value);
  return value;
}

function defineBuiltInTheme<const T extends BuiltInThemeDefinition>(definition: T): T {
  return deepFreeze(definition);
}

export const ECHO_VINYL = defineBuiltInTheme({
  id: "echo-vinyl",
  name: "黑胶沉浸",
  workspace: SHARED_WORKSPACE,
  immersive: {
    background: SHARED_IMMERSIVE_BACKGROUND,
    artwork: {
      kind: "vinyl",
      size: "medium",
      cornerRadiusPx: 0,
      playbackScale: {
        playing: 1,
        paused: 1,
        stopped: 1,
        idle: 1,
      },
      scaleTransition: {
        property: "transform",
        durationMs: 0,
        easing: "cubic-bezier(0.2, 0, 0, 1)",
        reducedMotionDurationMs: 0,
      },
      vinyl: {
        geometry: {
          coverDiameterPercent: 56,
          ringInsetPercent: 22,
          tonearmTopPercent: -21,
        },
        details: {
          concentricGrooves: true,
          trackSeparators: true,
          rim: true,
          sectorReflection: true,
          metallicTonearm: true,
        },
        rotation: {
          durationMs: 12_000,
          playbackOnly: true,
          reducedMotion: "preserve",
        },
      },
    },
    transition: SHARED_IMMERSIVE_TRANSITION,
  },
  lyrics: SHARED_LYRICS,
} satisfies BuiltInThemeDefinition);

export const ECHO_SQUARE = defineBuiltInTheme({
  id: "echo-square",
  name: "方寸律动",
  workspace: SHARED_WORKSPACE,
  immersive: {
    background: SHARED_IMMERSIVE_BACKGROUND,
    artwork: {
      kind: "square",
      size: "medium",
      cornerRadiusPx: 24,
      playbackScale: {
        playing: 1,
        paused: 0.82,
        stopped: 0.82,
        idle: 0.82,
      },
      scaleTransition: {
        property: "transform",
        durationMs: 220,
        easing: "cubic-bezier(0.2, 0, 0, 1)",
        reducedMotionDurationMs: 0,
      },
    },
    transition: SHARED_IMMERSIVE_TRANSITION,
  },
  lyrics: SHARED_LYRICS,
} satisfies BuiltInThemeDefinition);
