export type ThemeId = "echo-vinyl" | "echo-square";
export type BuiltInThemeName = "黑胶沉浸" | "方寸律动";
export type ColorScheme = "light" | "dark";

export interface SolidBackground {
  readonly kind: "solid";
  readonly color: string;
}

export interface GradientBackground {
  readonly kind: "gradient";
  readonly css: string;
}

export type ThemeBackground = SolidBackground | GradientBackground;

export interface WorkspaceColors {
  readonly background: string;
  readonly surface: string;
  readonly sidebar: string;
  readonly foreground: string;
  readonly muted: string;
  readonly accent: string;
  readonly border: string;
}

export interface WorkspaceMaterial {
  readonly sidebarAccentMixPercent: number;
  readonly overlays: {
    readonly menu: string;
    readonly panel: string;
    readonly scrim: string;
    readonly toast: string;
    readonly toastForeground: string;
  };
  readonly blurPx: {
    readonly menu: number;
    readonly panel: number;
    readonly playerBar: number;
    readonly modal: number;
  };
  readonly shadows: {
    readonly menu: string;
    readonly modal: string;
    readonly control: string;
  };
}

export interface WorkspaceDefinition {
  readonly scheme: ColorScheme;
  readonly colors: WorkspaceColors;
  readonly background: ThemeBackground;
  readonly material: WorkspaceMaterial;
}

export interface ImmersivePalette {
  readonly background: string;
  readonly glow: string;
  readonly glow2: string;
  readonly tint: string;
  readonly on: string;
}

export type ImmersiveBackgroundMode = "artworkLight" | "artworkDark" | "fixed";

export interface ImmersiveBackgroundDefinition {
  readonly mode: ImmersiveBackgroundMode;
  readonly fixed: ThemeBackground;
  readonly fallbackPalettes: {
    readonly light: ImmersivePalette;
    readonly dark: ImmersivePalette;
  };
}

export type ArtworkKind = "vinyl" | "square";
export type ArtworkSize = "small" | "medium" | "large";
export type ArtworkPlaybackState = "playing" | "paused" | "stopped" | "idle";

export interface ArtworkScaleTransition {
  readonly property: "transform";
  readonly durationMs: number;
  readonly easing: string;
  readonly reducedMotionDurationMs: number;
}

interface ArtworkBaseDefinition {
  readonly size: ArtworkSize;
  readonly cornerRadiusPx: number;
  readonly playbackScale: Readonly<Record<ArtworkPlaybackState, number>>;
  readonly scaleTransition: ArtworkScaleTransition;
}

export interface VinylArtworkDefinition extends ArtworkBaseDefinition {
  readonly kind: "vinyl";
  readonly vinyl: {
    readonly geometry: {
      readonly coverDiameterPercent: number;
      readonly ringInsetPercent: number;
      readonly tonearmTopPercent: number;
    };
    readonly details: {
      readonly concentricGrooves: boolean;
      readonly trackSeparators: boolean;
      readonly rim: boolean;
      readonly sectorReflection: boolean;
      readonly metallicTonearm: boolean;
    };
    readonly rotation: {
      readonly durationMs: number;
      readonly playbackOnly: boolean;
      readonly reducedMotion: "preserve";
    };
  };
}

export interface SquareArtworkDefinition extends ArtworkBaseDefinition {
  readonly kind: "square";
}

export type ImmersiveArtworkDefinition = VinylArtworkDefinition | SquareArtworkDefinition;

export interface ImmersiveTransition {
  readonly enterDurationMs: number;
  readonly exitDurationMs: number;
  readonly reducedMotionDurationMs: number;
  readonly easing: string;
}

export interface ImmersiveDefinition {
  readonly background: ImmersiveBackgroundDefinition;
  readonly artwork: ImmersiveArtworkDefinition;
  readonly transition: ImmersiveTransition;
}

export type LyricAlignment = "start" | "center";
export type LyricCurrentStyle = "bold" | "boldLarger" | "accent";
export type LyricFillMode = "none" | "line" | "estimatedCharacters";
export type LyricDistanceOpacities = readonly [number, number, number, number];
export type LyricEdgeMaskStops = readonly [number, number, number, number];

export interface LyricsDefinition {
  readonly fontSizePx: number;
  readonly lineHeight: number;
  readonly alignment: LyricAlignment;
  readonly currentStyle: LyricCurrentStyle;
  readonly fontWeight: number;
  readonly currentFontSizePx: number;
  readonly currentFontWeight: number;
  readonly compact: {
    readonly maxWidthPx: number;
    readonly fontSizePx: number;
    readonly currentFontSizePx: number;
  };
  readonly focus: {
    readonly fontSizePx: number;
    readonly currentFontSizePx: number;
  };
  readonly distanceFade: boolean;
  readonly distanceOpacityPercent: {
    readonly light: LyricDistanceOpacities;
    readonly dark: LyricDistanceOpacities;
  };
  readonly hoverOpacityPercent: number;
  readonly edgeFade: boolean;
  readonly edgeMaskStopsPercent: {
    readonly light: LyricEdgeMaskStops;
    readonly dark: LyricEdgeMaskStops;
  };
  readonly fill: LyricFillMode;
  readonly motion: {
    readonly styleTransitionMs: number;
    readonly fillTransitionMs: number;
    readonly fillEasing: "linear";
    readonly reducedMotion: {
      readonly transitionMs: number;
      readonly preserveFillProgress: boolean;
      readonly preserveCurrentLineAlignment: boolean;
      readonly smoothScroll: boolean;
    };
  };
}

export interface BuiltInThemeDefinition {
  readonly id: ThemeId;
  readonly name: BuiltInThemeName;
  readonly workspace: WorkspaceDefinition;
  readonly immersive: ImmersiveDefinition;
  readonly lyrics: LyricsDefinition;
}
