/** Library workspace types (task 10.4 / 10.5). */

/** The library views exposed in the shell. */
export type LibraryViewKind = "all" | "recent" | "favorites" | "artists" | "albums" | "playlist";

export interface SortValue<Field extends string> {
  readonly field: Field;
  readonly direction: "asc" | "desc";
}

/** Stable sort order labels shown to the user. */
export const SORT_FIELDS = [
  { value: "addedAt", label: "最近添加" },
  { value: "title", label: "歌曲名称" },
  { value: "artist", label: "歌手" },
  { value: "album", label: "专辑" },
  { value: "playCount", label: "播放次数" },
] as const;

export type SongSortField = (typeof SORT_FIELDS)[number]["value"];
export type SongSort = SortValue<SongSortField>;

export function formatSongSort(sort: SongSort): string {
  return `${sort.field}:${sort.direction}`;
}

const DIRECTORY_SORT_FIELDS = [
  { value: "name", label: { artist: "歌手名称", album: "专辑名称" } },
  { value: "songCount", label: { artist: "歌曲数量", album: "歌曲数量" } },
] as const;

export type DirectorySortField = (typeof DIRECTORY_SORT_FIELDS)[number]["value"];
export type DirectorySortScope = keyof (typeof DIRECTORY_SORT_FIELDS)[number]["label"];
export const directorySortFields: readonly DirectorySortField[] = DIRECTORY_SORT_FIELDS.map(
  ({ value }) => value,
);

export function directorySortOptions(scope: DirectorySortScope) {
  return DIRECTORY_SORT_FIELDS.map(({ value, label }) => ({ value, label: label[scope] }));
}
