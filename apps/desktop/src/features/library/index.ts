/**
 * Shared library capabilities for sibling features.
 * App alone composes LibraryWorkspace, whose UI also consumes playlist capabilities.
 */
import { resetLibraryCounts as resetCounts } from "./libraryCounts";
import { resetSongUpdates as resetUpdates } from "./songUpdates";
import { resetLibraryInvalidations as resetInvalidations } from "./libraryInvalidation";
import { resetFavoriteMutations } from "./favoriteMutation";

export { CollectionNavigationProvider } from "./collectionNavigation";
export { useOptionalCollectionNavigation } from "./collectionNavigationContext";
export type { CollectionNavigation } from "./collectionNavigationContext";
export { SongList } from "./SongList";
export { formatDuration } from "./duration";
export { SongMenu } from "./SongMenu";
export { BatchSongMenu, SelectionModeButton } from "./BatchSongActions";
export type { BatchSongActionHandlers, BatchSongActionOptions } from "./BatchSongActions";
export { ConfirmationDialog } from "./ConfirmationDialog";
export { ScanReportDialog } from "./ScanReportDialog";
export type { MenuAnchor, SongMenuProps } from "./SongMenu";
export { useMenuTrigger } from "./menuTrigger";
export { useSongMenuAnchor } from "./menuAnchor";
export type { SongMenuAnchorController, SongMenuEntry, SongMenuTarget } from "./menuAnchor";
export { useBatchSongActions } from "./useBatchSongActions";
export type { BatchSongActionsController, BatchSongActionsOptions } from "./useBatchSongActions";
export { SongSortControl } from "./SongSortControl";
export { formatSongSort, SORT_FIELDS } from "./types";
export { useStoredSongSort } from "./sortPreferences";
export { useSongSelection } from "./useSongSelection";
export type { SongSelection } from "./useSongSelection";
export { useLocateSong } from "./useLocateSong";
export { LocateButton } from "./LocateButton";
export type { LocateSongController } from "./useLocateSong";
export {
  runAddToPlaylistsBatch,
  runDeleteBatch,
  runFavoriteBatch,
  formatBatchFailureDetails,
  formatBatchResult,
  pendingBatchItems,
  runQueueBatch,
  runRemoveFromPlaylistBatch,
  runSequentialBatch,
  summarize,
  undoDeleteBatch,
} from "./batchOperations";
export type {
  BatchDecision,
  BatchItemResult,
  BatchItemStatus,
  BatchResult,
  UndoBatchResult,
} from "./batchOperations";
export { coverClass } from "./coverClass";
export {
  bumpLibraryCount,
  invalidateLibraryCounts,
  resetLibraryCounts,
  useLibraryCountSync,
  useLibraryCounts,
} from "./libraryCounts";
export type { LibraryCountView, LibraryCounts } from "./libraryCounts";
export {
  patchSongList,
  publishSongUpdate,
  resetSongUpdates,
  subscribeSongUpdates,
} from "./songUpdates";
export type { SongUpdate, SongUpdatePhase } from "./songUpdates";
export { setSongFavorite } from "./favoriteMutation";
export { notifyBatchOutcome, notifySavedPending, retrySavedOperations } from "./savedPendingNotice";
export type { SavedPendingOptions } from "./savedPendingNotice";
export {
  invalidateLibrary,
  resetLibraryInvalidations,
  startLibraryEvents,
  subscribeLibraryInvalidations,
} from "./libraryInvalidation";
export type { LibraryViewKind, SongSort } from "./types";

/** Reset feature-owned external state between isolated tests. */
export function resetLibraryState(): void {
  resetFavoriteMutations();
  resetCounts();
  resetUpdates();
  resetInvalidations();
}
