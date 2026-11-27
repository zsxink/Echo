import { useCallback, useEffect, useState } from "react";

import { SORT_FIELDS, type SongSort, type SongSortField } from "./types";

export type DirectorySortField = "name" | "songCount";
export type DirectorySortScope = "artist" | "album";
export type DirectorySort = Sort<DirectorySortField>;

interface Sort<Field extends string> {
  readonly field: Field;
  readonly direction: "asc" | "desc";
}

interface SortPreference<Field extends string> {
  readonly fallback: Sort<Field>;
  readonly fields: readonly Field[];
}

const songPreference: SortPreference<SongSortField> = {
  fallback: { field: "addedAt", direction: "desc" },
  fields: SORT_FIELDS.map(({ value }) => value),
};

const directoryPreference: SortPreference<DirectorySortField> = {
  fallback: { field: "name", direction: "asc" },
  fields: ["name", "songCount"],
};

function load<Field extends string>(
  key: string,
  { fallback, fields }: SortPreference<Field>,
): Sort<Field> {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(key) ?? "null");
    if (!value || typeof value !== "object") return fallback;

    const sort = value as Partial<Sort<Field>>;
    if (
      sort.field !== undefined &&
      fields.includes(sort.field) &&
      (sort.direction === "asc" || sort.direction === "desc")
    ) {
      return sort as Sort<Field>;
    }
  } catch {
    // Sorting remains usable when storage is unavailable or corrupt.
  }
  return fallback;
}

function useSortPreference<Field extends string>(
  key: string,
  preference: SortPreference<Field>,
): readonly [Sort<Field>, (next: Sort<Field>) => void] {
  const [entry, setEntry] = useState(() => ({ key, sort: load(key, preference) }));
  // A workspace can change views without unmounting. Read the new key during
  // render so each view immediately receives its own preference.
  const sort = entry.key === key ? entry.sort : load(key, preference);
  useEffect(() => {
    if (entry.key !== key) setEntry({ key, sort });
  }, [entry.key, key, sort]);

  const update = useCallback(
    (next: Sort<Field>) => {
      setEntry({ key, sort: next });
      try {
        localStorage.setItem(key, JSON.stringify(next));
      } catch {
        // The current view can continue sorting without persistent storage.
      }
    },
    [key],
  );
  return [sort, update];
}

export function useStoredSongSort(scope: string): readonly [SongSort, (next: SongSort) => void] {
  return useSortPreference(`echo-song-sort:${scope}`, songPreference);
}

export function useStoredDirectorySort(
  scope: DirectorySortScope,
): readonly [DirectorySort, (next: DirectorySort) => void] {
  return useSortPreference(`echo-directory-sort:${scope}`, directoryPreference);
}
