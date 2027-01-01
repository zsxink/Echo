export interface GraphemeSegmenter {
  segment(input: string): Iterable<{ segment: string }>;
}

function createSegmenter(): GraphemeSegmenter | null {
  if (typeof Intl.Segmenter !== "function") return null;
  try {
    return new Intl.Segmenter(undefined, { granularity: "grapheme" });
  } catch {
    return null;
  }
}

/** Prefer grapheme clusters and retain every code point when segmentation is unavailable. */
export function segmentGraphemes(
  text: string,
  segmenter: GraphemeSegmenter | null = createSegmenter(),
): string[] {
  if (!segmenter) return Array.from(text);
  try {
    return Array.from(segmenter.segment(text), ({ segment }) => segment);
  } catch {
    return Array.from(text);
  }
}
