import { useCallback, useEffect, useState } from "react";

import {
  directorySortFields,
  SORT_FIELDS,
  type DirectorySortField,
  type DirectorySortScope,
  type SongSort,
  type SongSortField,
  type SortValue,
} from "./types";

type DirectorySort = SortValue<DirectorySortField>;

interface SortPreference<Field extends string> {
  readonly fallback: SortValue<Field>;
  readonly fields: readonly Field[];
}

const songPreference: SortPreference<SongSortField> = {
  fallback: { field: "addedAt", direction: "desc" },
  fields: SORT_FIELDS.map(({ value }) => value),
};

const directoryPreference: SortPreference<DirectorySortField> = {
  fallback: { field: "name", direction: "asc" },
  fields: directorySortFields,
};

function load<Field extends string>(
  key: string,
  { fallback, fields }: SortPreference<Field>,
): SortValue<Field> {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(key) ?? "null");
    if (!value || typeof value !== "object") return fallback;

    const sort = value as Partial<SortValue<Field>>;
    if (
      sort.field !== undefined &&
      fields.includes(sort.field) &&
      (sort.direction === "asc" || sort.direction === "desc")
    ) {
      return sort as SortValue<Field>;
    }
  } catch {
    // Sorting remains usable when storage is unavailable or corrupt.
  }
  return fallback;
}

function useSortPreference<Field extends string>(
  key: string,
  preference: SortPreference<Field>,
): readonly [SortValue<Field>, (next: SortValue<Field>) => void] {
  const [entry, setEntry] = useState(() => ({ key, sort: load(key, preference) }));
  // A workspace can change views without unmounting. Read the new key during
  // render so each view immediately receives its own preference.
  const sort = entry.key === key ? entry.sort : load(key, preference);
  useEffect(() => {
    if (entry.key !== key) setEntry({ key, sort });
  }, [entry.key, key, sort]);

  const update = useCallback(
    (next: SortValue<Field>) => {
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
