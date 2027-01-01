import { Hct, argbFromRgb } from "@material/material-color-utilities";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  contrastRatio,
  minimumContrast,
  rgbFromCssColor,
  type Rgb,
} from "../../styles/colorContrast";
import {
  WCAG_LARGE_TEXT_CONTRAST,
  WCAG_TEXT_CONTRAST,
  type CalculatedImmersivePalette,
} from "../../styles/themeTokens";
import { loadArtworkPalette, paletteFromPixels, type ArtworkPalette } from "./artworkPalette";

function rgba(red: number, green: number, blue: number, alpha = 255): number[] {
  return [red, green, blue, alpha];
}

function repeated(color: number[], count: number): number[] {
  return Array.from({ length: count }, () => color).flat();
}

function hexToRgb(hex: string): Rgb {
  const rgb = rgbFromCssColor(hex);
  if (!rgb) throw new Error(`Expected a concrete RGB color: ${hex}`);
  return rgb;
}

function hct(hex: string): Hct {
  return Hct.fromInt(argbFromRgb(...hexToRgb(hex)));
}

function hueDistance(first: number, second: number): number {
  const difference = Math.abs(first - second);
  return Math.min(difference, 360 - difference);
}

function expectSafeVariant(palette: CalculatedImmersivePalette): void {
  const surfaces = [palette.background, palette.glow, palette.glow2];
  expect(minimumContrast(palette.on, surfaces)).toBeGreaterThanOrEqual(WCAG_TEXT_CONTRAST);
  for (const accent of [
    palette.accents.accent,
    palette.accents.accentHover,
    palette.accents.accentStrong,
    palette.accents.accentStrongHover,
  ]) {
    expect(minimumContrast(accent, surfaces)).toBeGreaterThanOrEqual(WCAG_LARGE_TEXT_CONTRAST);
    expect(contrastRatio(accent, palette.accents.onAccent)).toBeGreaterThanOrEqual(
      WCAG_TEXT_CONTRAST,
    );
  }
}

function expectDeterministicPair(pixels: number[]): ArtworkPalette {
  const bytes = new Uint8ClampedArray(pixels);
  const first = paletteFromPixels(bytes);
  expect(first).not.toBeNull();
  if (!first) throw new Error("Expected artwork pixels to produce a palette");
  expect(paletteFromPixels(bytes)).toStrictEqual(first);
  for (const variant of [first.light, first.dark]) expectSafeVariant(variant);
  expect(hct(first.light.background).tone).toBeGreaterThan(80);
  expect(hct(first.dark.background).tone).toBeLessThan(40);
  expect(hct(first.light.on).tone).toBeLessThan(50);
  expect(hct(first.dark.on).tone).toBeGreaterThan(70);
  return first;
}

/** The ink `artwork.css` paints inactive lyrics with, composited over whatever
 * sits behind the column — the stylesheet fades to 20% transparency. Opacity is
 * what makes muted lyrics unreadable on a light surface (the prototype's
 * 30%-transparent *white* was readable on a dark one; the same pair inverted is
 * not), so this is the pair worth pinning. */
function inkAt80PercentOver(ink: Rgb, background: Rgb): Rgb {
  return [
    Math.round(ink[0] * 0.8 + background[0] * 0.2),
    Math.round(ink[1] * 0.8 + background[1] * 0.2),
    Math.round(ink[2] * 0.8 + background[2] * 0.2),
  ];
}

class TestImage {
  static instances: TestImage[] = [];
  crossOrigin: string | null = null;
  naturalWidth = 2;
  naturalHeight = 2;
  onload: ((event: Event) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  url = "";

  constructor() {
    TestImage.instances.push(this);
  }

  set src(url: string) {
    this.url = url;
  }
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  TestImage.instances = [];
});

describe("paletteFromPixels", () => {
  it("returns no palette when every pixel is transparent", () => {
    expect(
      paletteFromPixels(new Uint8ClampedArray([...rgba(50, 120, 220, 0), ...rgba(255, 0, 0, 0)])),
    ).toBeNull();
  });

  it.each([
    ["highlight", rgba(250, 250, 246)],
    ["deep", rgba(4, 7, 18)],
    ["low saturation", rgba(124, 126, 125)],
    ["black", rgba(0, 0, 0)],
    ["white", rgba(255, 255, 255)],
    ["semi-transparent", [...rgba(255, 0, 0, 0), ...rgba(30, 100, 210, 128)]],
    ["grayscale", [...repeated(rgba(94, 94, 94), 8), ...repeated(rgba(180, 180, 180), 4)]],
  ])("derives stable, readable light and dark palettes for %s pixels", (_name, pixels) => {
    expectDeterministicPair(pixels);
  });

  it("uses the hue of partially transparent artwork in both variants", () => {
    const palette = paletteFromPixels(new Uint8ClampedArray(rgba(30, 100, 210, 128)));

    expect(palette).not.toBeNull();
    for (const variant of [palette!.light, palette!.dark]) {
      expect(hct(variant.tint).hue).toBeGreaterThan(220);
      expect(hct(variant.tint).hue).toBeLessThan(310);
    }
  });

  it("keeps a large cover color ahead of a tiny vivid accent", () => {
    const pixels = new Uint8ClampedArray([
      ...repeated(rgba(22, 72, 154), 180),
      ...repeated(rgba(255, 12, 30), 6),
    ]);

    const palette = paletteFromPixels(pixels);

    expect(palette).not.toBeNull();
    for (const variant of [palette!.light, palette!.dark]) {
      // The blue cover is near hue 270; a small red logo must not win selection.
      expect(hct(variant.tint).hue).toBeGreaterThan(220);
      expect(hct(variant.tint).hue).toBeLessThan(310);
    }
  });

  it("derives the second glow from the selected primary in both variants", () => {
    const palette = expectDeterministicPair([
      ...repeated(rgba(22, 72, 154), 160),
      ...repeated(rgba(204, 124, 40), 60),
    ]);

    for (const variant of [palette.light, palette.dark]) {
      const primaryHue = hct(variant.tint).hue;
      expect(hueDistance(hct(variant.glow2).hue, primaryHue)).toBeLessThan(25);
      expect(hueDistance(hct(variant.glow).hue, primaryHue)).toBeGreaterThan(25);
      expect(variant.glow2).not.toBe(variant.glow);
    }
  });

  it("returns one pair of palettes for one artwork, however many times it is asked", () => {
    // Three near-identical greens whose weighted scores are almost tied, so the
    // winner is decided by whatever clustering the extraction produces. It must
    // not come from a random source: `QuantizerCelebi` seeds its k-means
    // cluster assignment from `Math.random`, and on exactly this input it
    // returned four different palettes across thirty runs. That is not a
    // theoretical wobble — a cover like this (a green cover whose runner-up is
    // a dark neutral) flipped between a tinted and an almost-theme background
    // between launches, which reads in the app as "the background follows the
    // cover… sometimes". Fifty runs make a random quantiser's escape
    // improbable enough to be a reliable red.
    const pixels = new Uint8ClampedArray([
      ...repeated(rgba(40, 60, 40), 40),
      ...repeated(rgba(45, 58, 42), 38),
      ...repeated(rgba(38, 62, 44), 36),
    ]);

    const first = paletteFromPixels(pixels);

    expect(first).not.toBeNull();
    for (let attempt = 0; attempt < 50; attempt += 1) {
      expect(paletteFromPixels(pixels)).toStrictEqual(first);
    }
  });

  it("keeps grayscale artwork neutral and supplies light, readable palettes", () => {
    const pixels = new Uint8ClampedArray([
      ...repeated(rgba(94, 94, 94), 64),
      ...repeated(rgba(180, 180, 180), 32),
    ]);

    const palette = paletteFromPixels(pixels);

    expect(palette).not.toBeNull();
    for (const variant of [palette!.light, palette!.dark]) {
      for (const color of [
        variant.tint,
        variant.background,
        variant.glow,
        variant.glow2,
        variant.on,
      ]) {
        expect(hct(color).chroma).toBeLessThan(5);
      }
      expectSafeVariant(variant);
    }
    // 素白: the surface is a light paper now, so a *dark* background is the
    // regression — the failure mode that made every cover read as 黑灰.
    expect(hct(palette!.light.background).tone).toBeGreaterThan(80);
    // The two colours the immersion surface actually paints on top of each
    // other: ink on paper, at AAA.
    expect(contrastRatio(palette!.light.background, palette!.light.on)).toBeGreaterThanOrEqual(7);
    // And the weakest pair on the surface: an inactive lyric over the corner
    // wash, which must still clear AA.
    const glow = hexToRgb(palette!.light.glow);
    const muted = inkAt80PercentOver(hexToRgb(palette!.light.on), glow);
    expect(contrastRatio(muted, glow)).toBeGreaterThanOrEqual(4.5);
  });
});

describe("loadArtworkPalette", () => {
  function installCanvas(pixels: Uint8ClampedArray) {
    const drawImage = vi.fn();
    const getImageData = vi.fn(() => ({ data: pixels }));
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
      drawImage,
      getImageData,
    } as unknown as CanvasRenderingContext2D);
    vi.stubGlobal("Image", TestImage);
    return { drawImage, getImageData };
  }

  it("shares an in-flight extraction and caches the complete successful pair", async () => {
    installCanvas(new Uint8ClampedArray([...rgba(23, 90, 150), ...rgba(23, 90, 150)]));
    const key = "palette-test-success";
    const first = loadArtworkPalette(key, "cover://first");
    const second = loadArtworkPalette(key, "cover://ignored-after-share");

    expect(first).toBe(second);
    expect(TestImage.instances).toHaveLength(1);
    expect(TestImage.instances[0].crossOrigin).toBe("anonymous");
    TestImage.instances[0].onload?.(new Event("load"));
    const result = await first;
    expect(result).toMatchObject({
      light: {
        background: expect.stringMatching(/^#[0-9a-f]{6}$/i),
        glow2: expect.stringMatching(/^#[0-9a-f]{6}$/i),
      },
      dark: {
        background: expect.stringMatching(/^#[0-9a-f]{6}$/i),
        glow2: expect.stringMatching(/^#[0-9a-f]{6}$/i),
      },
    });

    await expect(loadArtworkPalette(key, "cover://cached")).resolves.toStrictEqual(result);
    expect(TestImage.instances).toHaveLength(1);
  });

  it("does not cache a failed image, so that key can be retried", async () => {
    installCanvas(new Uint8ClampedArray(rgba(20, 20, 20)));
    const key = "palette-test-retry-after-error";
    const failed = loadArtworkPalette(key, "cover://broken");
    TestImage.instances[0].onerror?.(new Event("error"));
    await expect(failed).resolves.toBeNull();

    const retry = loadArtworkPalette(key, "cover://recovered");
    expect(TestImage.instances).toHaveLength(2);
    TestImage.instances[1].onload?.(new Event("load"));
    await expect(retry).resolves.not.toBeNull();
  });

  it("does not cache a tainted canvas and releases the key for retry", async () => {
    const { getImageData } = installCanvas(new Uint8ClampedArray(rgba(20, 20, 20)));
    getImageData.mockImplementation(() => {
      throw new DOMException("The canvas is tainted", "SecurityError");
    });
    const key = "palette-test-retry-after-tainted-canvas";
    const failed = loadArtworkPalette(key, "cover://tainted");
    TestImage.instances[0].onload?.(new Event("load"));
    await expect(failed).resolves.toBeNull();

    getImageData.mockImplementation(() => ({ data: new Uint8ClampedArray(rgba(20, 20, 20)) }));
    const retry = loadArtworkPalette(key, "cover://origin-clean");
    expect(TestImage.instances).toHaveLength(2);
    TestImage.instances[1].onload?.(new Event("load"));
    await expect(retry).resolves.not.toBeNull();
  });

  it("settles a stalled image and releases its in-flight entry for retry", async () => {
    vi.useFakeTimers();
    installCanvas(new Uint8ClampedArray(rgba(20, 20, 20)));
    const key = "palette-test-timeout-retry";
    const stalled = loadArtworkPalette(key, "cover://stalled");
    await vi.advanceTimersByTimeAsync(3000);
    await expect(stalled).resolves.toBeNull();

    const retry = loadArtworkPalette(key, "cover://retry");
    expect(TestImage.instances).toHaveLength(2);
    TestImage.instances[1].onload?.(new Event("load"));
    await expect(retry).resolves.not.toBeNull();
  });
});
