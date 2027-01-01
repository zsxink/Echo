import type { MockSong } from "./mock-bridge-state";

export const LYRIC_PERFORMANCE_SONG_ID = "lyric-performance-song";
export const LYRIC_PERFORMANCE_LINE_COUNT = 240;
export const LYRIC_PERFORMANCE_LINE_INTERVAL_S = 4;
export const LYRIC_PERFORMANCE_MEASURE_INDEX = 120;
export const LYRIC_PERFORMANCE_DURATION_S =
  LYRIC_PERFORMANCE_LINE_COUNT * LYRIC_PERFORMANCE_LINE_INTERVAL_S;

const LONG_LINE_SEGMENT =
  "山河回声 Echo 性能 Cafe\u0301 e\u0301 家族👨‍👩‍👧‍👦 旗帜🇨🇳 Latin lyrics 逐字填色";

export const LYRIC_PERFORMANCE_LONG_TEXT = Array.from(
  { length: 6 },
  (_, index) => `段${index + 1}｜${LONG_LINE_SEGMENT}`,
).join(" · ");

export function lyricPerformanceSong(): MockSong {
  return {
    id: LYRIC_PERFORMANCE_SONG_ID,
    title: "长歌词性能验收",
    artist: "Echo E2E",
    album: "真实浏览器性能",
    durationS: LYRIC_PERFORMANCE_DURATION_S,
    favorite: false,
    playCount: 0,
    availability: "available",
    relativePath: "lyric-performance.flac",
  };
}

export function createLyricPerformanceLines(): { seconds: number; text: string }[] {
  return Array.from({ length: LYRIC_PERFORMANCE_LINE_COUNT }, (_, index) => ({
    seconds: index * LYRIC_PERFORMANCE_LINE_INTERVAL_S,
    text:
      index === LYRIC_PERFORMANCE_MEASURE_INDEX
        ? LYRIC_PERFORMANCE_LONG_TEXT
        : `长歌词第 ${String(index + 1).padStart(3, "0")} 行｜CJK 与 Latin ${index + 1}`,
  }));
}
