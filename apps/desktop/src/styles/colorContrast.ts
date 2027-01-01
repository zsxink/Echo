import {
  Hct,
  argbFromRgb,
  blueFromArgb,
  greenFromArgb,
  redFromArgb,
} from "@material/material-color-utilities";

export type Rgb = readonly [number, number, number];

export interface HctColorSource {
  readonly hue: number;
  readonly chroma: number;
  readonly tone?: number;
}

function linearToSrgb(channel: number): number {
  const clamped = Math.min(1, Math.max(0, channel));
  const encoded = clamped <= 0.0031308 ? clamped * 12.92 : 1.055 * clamped ** (1 / 2.4) - 0.055;
  return Math.round(encoded * 255);
}

function rgbFromOklch(color: string): Rgb | null {
  const match = color.match(/^oklch\(\s*([\d.]+)(%?)\s+([\d.]+)\s+(-?[\d.]+)(?:deg)?\s*\)$/i);
  if (!match) return null;
  const lightness = Number(match[1]) / (match[2] ? 100 : 1);
  const chroma = Number(match[3]);
  const radians = (Number(match[4]) * Math.PI) / 180;
  const a = chroma * Math.cos(radians);
  const b = chroma * Math.sin(radians);
  const lRoot = lightness + 0.3963377774 * a + 0.2158037573 * b;
  const mRoot = lightness - 0.1055613458 * a - 0.0638541728 * b;
  const sRoot = lightness - 0.0894841775 * a - 1.291485548 * b;
  const l = lRoot ** 3;
  const m = mRoot ** 3;
  const s = sRoot ** 3;
  return [
    linearToSrgb(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
    linearToSrgb(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
    linearToSrgb(-0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s),
  ];
}

export function rgbFromCssColor(color: string): Rgb | null {
  const normalized = color.trim().toLowerCase();
  if (normalized.startsWith("oklch(")) return rgbFromOklch(normalized);
  const hex = normalized.match(/^#([\da-f]{3}|[\da-f]{6})$/i)?.[1];
  if (!hex) return null;
  const expanded = hex.length === 3 ? [...hex].map((channel) => channel.repeat(2)).join("") : hex;
  return [
    Number.parseInt(expanded.slice(0, 2), 16),
    Number.parseInt(expanded.slice(2, 4), 16),
    Number.parseInt(expanded.slice(4, 6), 16),
  ];
}

export function hexFromRgb([red, green, blue]: Rgb): string {
  return `#${[red, green, blue].map((channel) => channel.toString(16).padStart(2, "0")).join("")}`;
}

export function hctToRgb(source: HctColorSource, tone: number): Rgb {
  const argb = Hct.from(source.hue, source.chroma, tone).toInt();
  return [redFromArgb(argb), greenFromArgb(argb), blueFromArgb(argb)];
}

export function hctFromRgb([red, green, blue]: Rgb): HctColorSource {
  const color = Hct.fromInt(argbFromRgb(red, green, blue));
  return { hue: color.hue, chroma: color.chroma, tone: color.tone };
}

function linearChannel(channel: number): number {
  const normalized = channel / 255;
  return normalized <= 0.04045 ? normalized / 12.92 : ((normalized + 0.055) / 1.055) ** 2.4;
}

export function relativeLuminance([red, green, blue]: Rgb): number {
  return 0.2126 * linearChannel(red) + 0.7152 * linearChannel(green) + 0.0722 * linearChannel(blue);
}

function rgbOf(color: string | Rgb): Rgb {
  if (typeof color !== "string") return color;
  const rgb = rgbFromCssColor(color);
  if (!rgb) throw new Error(`WCAG contrast requires a concrete RGB color: ${color}`);
  return rgb;
}

export function contrastRatio(first: string | Rgb, second: string | Rgb): number {
  const firstLuminance = relativeLuminance(rgbOf(first));
  const secondLuminance = relativeLuminance(rgbOf(second));
  const lighter = Math.max(firstLuminance, secondLuminance);
  const darker = Math.min(firstLuminance, secondLuminance);
  return (lighter + 0.05) / (darker + 0.05);
}

export function minimumContrast(foreground: string, backgrounds: readonly string[]): number {
  return Math.min(...backgrounds.map((background) => contrastRatio(foreground, background)));
}
