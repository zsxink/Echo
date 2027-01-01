import { afterEach, describe, expect, it, vi } from "vitest";

import { segmentGraphemes } from "./lyricGraphemes";

const complex = "A👨‍👩‍👧‍👦e\u0301中 👍🏽\t";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("lyric grapheme segmentation", () => {
  it("uses Intl.Segmenter for ZWJ emoji, modifiers, combining marks, CJK and whitespace", () => {
    expect(segmentGraphemes(complex)).toEqual(["A", "👨‍👩‍👧‍👦", "e\u0301", "中", " ", "👍🏽", "\t"]);
    expect(segmentGraphemes("1️⃣🇨🇳")).toEqual(["1️⃣", "🇨🇳"]);
  });

  it("supports an explicit code-point fallback without losing or reordering text", () => {
    const fallback = segmentGraphemes(complex, null);
    expect(fallback).toEqual(Array.from(complex));
    expect(fallback.join("")).toBe(complex);
    expect(fallback).not.toEqual(segmentGraphemes(complex));
  });

  it("falls back when Intl.Segmenter is unavailable", () => {
    vi.stubGlobal("Intl", { ...Intl, Segmenter: undefined });
    expect(segmentGraphemes(complex)).toEqual(Array.from(complex));
  });

  it("falls back when the Intl.Segmenter constructor fails", () => {
    vi.stubGlobal("Intl", {
      ...Intl,
      Segmenter: class {
        constructor() {
          throw new Error("unsupported locale");
        }
      },
    });
    expect(segmentGraphemes(complex)).toEqual(Array.from(complex));
  });

  it("falls back if a supplied segmenter cannot segment the input", () => {
    const broken = {
      segment(): Iterable<{ segment: string }> {
        throw new Error("segmentation failed");
      },
    };
    expect(segmentGraphemes(complex, broken)).toEqual(Array.from(complex));
  });
});
