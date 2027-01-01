/** Deterministic library states shared by browser E2E scenarios. */
import type { AppearanceSelection } from "../src/ipc/ipc-types.generated";
import {
  LYRIC_PERFORMANCE_MEASURE_INDEX,
  LYRIC_PERFORMANCE_LINE_INTERVAL_S,
  lyricPerformanceSong,
} from "./mock-bridge-lyric-performance";

/** Window-plugin actions the scenarios can assert against (issue #76). */
export type WindowAction = "minimize" | "toggle_maximize" | "close";

/** Mutable backing record owned by the fake desktop library. */
export interface MockSong {
  id: string;
  title: string;
  artist: string;
  album: string;
  durationS: number;
  favorite: boolean;
  playCount: number;
  availability: "available" | "missing" | "pending-delete";
  relativePath: string;
  coverKey?: string;
}

/** A fake standalone song library the scenarios drive against. */
export interface E2EState {
  configured: boolean;
  readOnly: boolean;
  activeRoot: string;
  songs: MockSong[];
  playlists: { id: string; name: string; memberCount: number }[];
  appearance: AppearanceSelection;
  closeBehavior: "exit" | "background";
  importMode: "success" | "cancelled" | "mixed" | "failed";
  allSongsFailure: boolean;
  nowPlaying: { songId: string; position: number; playing: boolean } | null;
  /** Current maximized phase behind `plugin:window|is_maximized` (issue #76). */
  windowMaximized: boolean;
  /** Window-plugin actions recorded in invocation order. */
  windowActions: WindowAction[];
  /**
   * Cover payloads received by `set_playlist_cover`, in invocation order.
   * `bytes` is the wire value: a base64 string (or null), never a number[].
   */
  coverPayloads: { id: string; bytes: unknown; mime?: string | null }[];
  /** Wire payloads received by `preview_cover`, in invocation order. */
  coverPreviewPayloads: { bytes: unknown; mime: unknown }[];
}

export function defaultState(): E2EState {
  return {
    configured: false,
    readOnly: false,
    activeRoot: "",
    songs: [],
    playlists: [],
    appearance: { selectedThemeId: "echo-vinyl", immersiveBackgroundStyle: "light" },
    closeBehavior: "exit",
    importMode: "success",
    allSongsFailure: false,
    nowPlaying: null,
    windowMaximized: false,
    windowActions: [],
    coverPayloads: [],
    coverPreviewPayloads: [],
  };
}

export function makeSong(i: number, extra: Partial<MockSong> = {}): MockSong {
  return {
    id: `song-${i}`,
    title: `歌曲 ${i}`,
    artist: `艺人 ${i % 5}`,
    album: "专辑",
    durationS: 180 + (i % 200),
    favorite: i % 3 === 0,
    playCount: i,
    availability: "available",
    relativePath: `歌曲 ${i}.mp3`,
    // Two out of three sample songs simulate embedded artwork so a scenario
    // covers both the `.cover.has-image` path and the palette placeholder
    // (内置优先: a file with no embedded cover keeps the placeholder).
    coverKey: i % 3 === 0 ? undefined : `cv1-mock${i}`,
    ...extra,
  };
}

/** A readonly `SongView` reading of a mock song (the IPC DTO the UI sees). */
/** Apply a named seed onto the mock's initial library state. */
export function applySeed(state: E2EState, seed: string) {
  switch (seed) {
    case "empty": {
      // A1: no configured root, no songs.
      state.configured = false;
      state.activeRoot = "";
      state.songs = [];
      break;
    }
    case "medium": {
      // A2/A6/A7/A8: a configured medium library (a few dozen songs).
      state.configured = true;
      state.activeRoot = "/mock/library";
      state.songs = Array.from({ length: 40 }, (_, i) => makeSong(i));
      state.playlists = [{ id: "p1", name: "我的歌单", memberCount: 6 }];
      break;
    }
    case "favorites": {
      applySeed(state, "medium");
      // A6: exactly one searchable favorite.
      state.songs[3].favorite = true;
      state.songs[3].title = "歌曲 3";
      break;
    }
    case "library-50k": {
      state.configured = true;
      state.activeRoot = "/mock/library-50k";
      state.songs = Array.from({ length: 50_000 }, (_, i) => makeSong(i));
      break;
    }
    case "playing": {
      applySeed(state, "medium");
      // A8/A13: a song is the now-playing item.
      state.nowPlaying = { songId: "song-3", position: 0, playing: true };
      break;
    }
    case "lyric-performance": {
      state.configured = true;
      state.activeRoot = "/mock/lyric-performance";
      const song = lyricPerformanceSong();
      state.songs = [song];
      state.nowPlaying = {
        songId: song.id,
        position: LYRIC_PERFORMANCE_MEASURE_INDEX * LYRIC_PERFORMANCE_LINE_INTERVAL_S + 0.25,
        playing: false,
      };
      break;
    }
    case "visual-default":
    case "visual-empty":
    case "visual-long-title":
    case "visual-readonly":
    case "visual-error": {
      state.configured = true;
      state.activeRoot = `/mock/${seed}`;
      if (seed === "visual-empty") break;
      state.songs = Array.from({ length: 18 }, (_, i) =>
        makeSong(i, {
          id: `${seed}-song-${String(i).padStart(2, "0")}`,
          title: `基线曲目 ${String(i).padStart(2, "0")}`,
          artist: `基线歌手 ${i % 3}`,
          album: `基线专辑 ${i % 4}`,
          relativePath: `visual-baseline/${seed}/${String(i).padStart(2, "0")}.flac`,
        }),
      );
      state.playlists = [{ id: `${seed}-playlist`, name: "视觉基线歌单", memberCount: 4 }];
      state.nowPlaying = {
        songId: `${seed}-song-04`,
        position: 42,
        playing: false,
      };
      if (seed === "visual-long-title") {
        Object.assign(state.songs[0], {
          title:
            "视觉基线长标题｜夜航西飞与城市回声 · A deliberately extended production-data title for workspace and now-playing truncation · 2026 Remaster · 第二段仍不应撑破布局",
          artist:
            "视觉基线超长歌手名｜The Ensemble With An Intentionally Extended Artist Credit And A Second Performing Collective · Featuring Another Long Artist Name",
          album: "视觉基线超长专辑名｜An Album Title That Must Stay Inside Its Own Table Cell",
        });
        state.nowPlaying = { songId: `${seed}-song-00`, position: 42, playing: false };
      }
      if (seed === "visual-readonly") state.readOnly = true;
      if (seed === "visual-error") {
        state.nowPlaying = null;
        state.allSongsFailure = true;
      }
      break;
    }
    default:
      break;
  }
}
