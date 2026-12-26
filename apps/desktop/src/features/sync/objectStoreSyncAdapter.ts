import { bridge, subscribeScoped } from "../../bridge";
import { OBJECT_STORE_SYNC_STATUS_EVENT } from "../../ipc/ipc-types.generated";
import type {
  ObjectStoreActionOutcomeDto,
  ObjectStoreCleanupReportDto,
  ObjectStoreCleanupSelectionDto,
  ObjectStoreConfigureRequest,
  ObjectStoreDeletionDecisionDto,
  ObjectStoreDeletionResolveDto,
  ObjectStoreDeletionReviewsDto,
  ObjectStoreIdentityChoiceDto,
  ObjectStoreIdentityConflictsDto,
  ObjectStoreIdentityResolveDto,
  ObjectStoreInitialScopeConfirmDto,
  ObjectStoreInitialScopeDto,
  ObjectStoreInventoryDto,
  ObjectStoreMergeConfirmDto,
  ObjectStoreMergePreviewDto,
  ObjectStorePlaylistConflictsDto,
  ObjectStorePlaylistResolveDto,
  ObjectStorePreviewRequest,
  ObjectStorePriorWriterDecisionDto,
  ObjectStorePriorWriterResolveDto,
  ObjectStorePriorWritersDto,
  ObjectStoreRepairInspectionDto,
  ObjectStoreRepairOutcomeDto,
  ObjectStoreRepairTargetDto,
  ObjectStoreSyncStatusDto,
} from "../../ipc/ipc-types.generated";

/** Typed command facade for object-store library sync. */
export interface ObjectStoreSyncAdapter {
  status(): Promise<ObjectStoreSyncStatusDto>;
  subscribeStatus(
    handler: (status: ObjectStoreSyncStatusDto) => void,
    onError?: (error: unknown) => void,
  ): () => void;
  configure(request: ObjectStoreConfigureRequest): Promise<ObjectStoreSyncStatusDto>;
  enable(): Promise<ObjectStoreSyncStatusDto>;
  disable(): Promise<ObjectStoreSyncStatusDto>;
  pause(): Promise<ObjectStoreSyncStatusDto>;
  resume(): Promise<ObjectStoreSyncStatusDto>;
  cancel(): Promise<ObjectStoreSyncStatusDto>;
  syncNow(): Promise<ObjectStoreSyncStatusDto>;
  retry(): Promise<ObjectStoreSyncStatusDto>;
  unbind(): Promise<ObjectStoreSyncStatusDto>;
  preview(request: ObjectStorePreviewRequest): Promise<ObjectStoreMergePreviewDto>;
  previewConfirm(previewId: string): Promise<ObjectStoreMergeConfirmDto>;
  previewCancel(previewId: string): Promise<ObjectStoreActionOutcomeDto>;
  initialScope(): Promise<ObjectStoreInitialScopeDto>;
  initialScopeConfirm(
    previewId: string,
    scopeVersion: number,
  ): Promise<ObjectStoreInitialScopeConfirmDto>;
  identityConflicts(): Promise<ObjectStoreIdentityConflictsDto>;
  identityResolve(
    previewId: string,
    choices: readonly ObjectStoreIdentityChoiceDto[],
  ): Promise<ObjectStoreIdentityResolveDto>;
  playlistConflicts(): Promise<ObjectStorePlaylistConflictsDto>;
  playlistRename(playlistId: string, name: string): Promise<ObjectStorePlaylistResolveDto>;
  deletionReviews(): Promise<ObjectStoreDeletionReviewsDto>;
  deletionResolve(
    reviewId: string,
    decision: ObjectStoreDeletionDecisionDto,
  ): Promise<ObjectStoreDeletionResolveDto>;
  priorWriters(): Promise<ObjectStorePriorWritersDto>;
  priorWriterResolve(
    writerId: string,
    decision: ObjectStorePriorWriterDecisionDto,
  ): Promise<ObjectStorePriorWriterResolveDto>;
  repairInspect(target: ObjectStoreRepairTargetDto): Promise<ObjectStoreRepairInspectionDto>;
  repairConfirm(inspectionId: string, confirm: boolean): Promise<ObjectStoreRepairOutcomeDto>;
  inventory(): Promise<ObjectStoreInventoryDto>;
  inventoryCleanup(
    previewId: string,
    selection: ObjectStoreCleanupSelectionDto,
    confirm: boolean,
  ): Promise<ObjectStoreCleanupReportDto>;
}

export const objectStoreSyncAdapter: ObjectStoreSyncAdapter = {
  status: () => bridge.call("object_store_sync_status"),
  subscribeStatus: (handler, onError) =>
    subscribeScoped(OBJECT_STORE_SYNC_STATUS_EVENT, handler, onError),
  configure: (request) => bridge.call("object_store_sync_configure", { request }),
  enable: () => bridge.call("object_store_sync_enable"),
  disable: () => bridge.call("object_store_sync_disable"),
  pause: () => bridge.call("object_store_sync_pause"),
  resume: () => bridge.call("object_store_sync_resume"),
  cancel: () => bridge.call("object_store_sync_cancel"),
  syncNow: () => bridge.call("object_store_sync_now"),
  retry: () => bridge.call("object_store_sync_retry"),
  unbind: () => bridge.call("object_store_sync_unbind"),
  preview: (request) => bridge.call("object_store_sync_preview", request),
  previewConfirm: (previewId) => bridge.call("object_store_sync_preview_confirm", { previewId }),
  previewCancel: (previewId) => bridge.call("object_store_sync_preview_cancel", { previewId }),
  initialScope: () => bridge.call("object_store_sync_initial_scope"),
  initialScopeConfirm: (previewId, scopeVersion) =>
    bridge.call("object_store_sync_initial_scope_confirm", { previewId, scopeVersion }),
  identityConflicts: () => bridge.call("object_store_sync_identity_conflicts"),
  identityResolve: (previewId, choices) =>
    bridge.call("object_store_sync_identity_resolve", { previewId, choices }),
  playlistConflicts: () => bridge.call("object_store_sync_playlist_conflicts"),
  playlistRename: (playlistId, name) =>
    bridge.call("object_store_sync_playlist_rename", { playlistId, name }),
  deletionReviews: () => bridge.call("object_store_sync_deletion_reviews"),
  deletionResolve: (reviewId, decision) =>
    bridge.call("object_store_sync_deletion_resolve", { reviewId, decision }),
  priorWriters: () => bridge.call("object_store_sync_prior_writers"),
  priorWriterResolve: (writerId, decision) =>
    bridge.call("object_store_sync_prior_writer_resolve", { writerId, decision }),
  repairInspect: (target) => bridge.call("object_store_sync_repair_inspect", { target }),
  repairConfirm: (inspectionId, confirm) =>
    bridge.call("object_store_sync_repair_confirm", { inspectionId, confirm }),
  inventory: () => bridge.call("object_store_sync_inventory"),
  inventoryCleanup: (previewId, selection, confirm) =>
    bridge.call("object_store_sync_inventory_cleanup", { previewId, selection, confirm }),
};
