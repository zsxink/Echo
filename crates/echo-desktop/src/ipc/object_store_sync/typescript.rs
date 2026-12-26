//! Deterministic TypeScript contract fragment for object-store sync DTOs.

#[must_use]
#[allow(clippy::too_many_lines)] // One deterministic generated TypeScript contract.
pub const fn typescript() -> &'static str {
    r"export type ObjectStoreAddressingDto = 'path' | 'virtual_hosted';
export type ObjectStorePhaseDto = 'unconfigured' | 'disabled' | 'paused' | 'unbound' | 'idle' | 'running' | 'pending' | 'conflict' | 'authorization_required' | 'error' | 'shutting_down';
export type ObjectStoreSyncState = 'unconfigured' | 'disabled' | 'paused' | 'unbound' | 'idle' | 'saved' | 'transferring' | 'pending' | 'waiting' | 'conflict' | 'authorization_required' | 'complete' | 'offline' | 'error';
export type ObjectStoreFailureKindDto = 'network' | 'permission_denied' | 'conflict' | 'incompatible' | 'authorization_required' | 'invalid' | 'vault' | 'local' | 'cancelled' | 'protocol' | 'repair' | 'unsupported';
export type ObjectStoreWaitReasonDto = 'network_offline' | 'remote_busy' | 'upload_claim_waiting' | 'permission_lost' | 'disk_full' | 'conflict' | 'maintenance' | 'authorization_required' | 'local_unavailable';
export type ObjectStoreConflictKindDto = 'conflict' | 'maintenance' | 'authorization_required' | 'permission_lost';
export type ObjectStoreActionOutcomeKind = 'completed' | 'pending' | 'stale' | 'conflict' | 'permission_lost' | 'disk_full' | 'offline' | 'unsupported' | 'invalid' | 'cancelled' | 'waiting' | 'authorization_required';
export type ObjectStoreProvenanceDto = 'local_library' | 'unverified_backup';
export type ObjectStoreStaleReasonDto = 'local' | 'remote' | 'evidence' | 'capacity' | 'plan';
export type ObjectStoreMappingStatusDto = 'unique' | 'ambiguous' | 'untrusted' | 'awaiting_completion' | 'missing_evidence' | 'review';
export type ObjectStorePathResolutionDto = 'rename_local' | 'blocked';
export type ObjectStoreRecoveryModeDto = 'original_owner' | 'other_device' | 'not_initializing' | 'unavailable';
export type ObjectStoreDeletionDecisionDto = 'publish_delete' | 'keep_remote' | 'undo' | 'reconfirm';
export type ObjectStorePriorWriterDecisionDto = 'accept_current' | 'submit_new_edit';
export type ObjectStoreRepairReasonDto = 'missing' | 'corrupt';
export type ObjectStoreRepairTargetDto =
  | { readonly kind: 'song'; readonly songId: string }
  | { readonly kind: 'digest'; readonly digest: string; readonly byteLen?: number | null; readonly reason?: ObjectStoreRepairReasonDto | null };
export type ObjectStoreCleanupSelectionDto =
  | { readonly kind: 'all_reclaimable' }
  | { readonly kind: 'keys'; readonly keys: readonly string[] };

export interface ObjectStoreAmountDto {
  readonly items: number;
  readonly bytes: number;
}
export interface ObjectStoreSavedDto {
  readonly plays: number;
  readonly operations: number;
}
export interface ObjectStoreTransferringDto {
  readonly active: boolean;
  readonly roundId: number | null;
  readonly pendingOperations: number;
  readonly pendingCandidates: number;
  readonly pendingIncoming: number;
}
export interface ObjectStorePendingDto {
  readonly operations: number;
  readonly candidates: number;
  readonly incoming: number;
  readonly frozenBatch: boolean;
  readonly confirmedBatch: number | null;
  readonly waitingUploads: number;
  readonly conflicts: number;
}
export interface ObjectStoreCompleteDto {
  readonly version: number | null;
  readonly observedVersion: number | null;
  readonly offlineComplete: boolean;
}
export interface ObjectStoreWaitingDto {
  readonly waitingUploads: number;
  readonly eligible: boolean;
  readonly reason: ObjectStoreWaitReasonDto | null;
  readonly timeoutTakeoverAvailable: boolean;
  readonly canRetry: boolean;
  readonly messageKey: string;
}
export interface ObjectStoreConflictDto {
  readonly active: boolean;
  readonly kind: ObjectStoreConflictKindDto | null;
  readonly canRetry: boolean;
  readonly messageKey: string;
}
export interface ObjectStoreFailureDto {
  readonly kind: ObjectStoreFailureKindDto;
  readonly messageKey: string;
}
export interface ObjectStoreConfigSummaryDto {
  readonly origin: string;
  readonly region: string;
  readonly bucket: string;
  readonly prefix: string;
  readonly addressing: ObjectStoreAddressingDto;
  readonly hasSyncCredential: boolean;
  readonly hasMaintenanceCredential: boolean;
}
export interface ObjectStoreCapabilitiesDto {
  readonly transport: boolean;
  readonly preview: boolean;
  readonly initialScope: boolean;
  readonly identity: boolean;
  readonly playlistConflicts: boolean;
  readonly deletionReviews: boolean;
  readonly priorWriters: boolean;
  readonly repair: boolean;
  readonly inventory: boolean;
  readonly cleanup: boolean;
  readonly unsupportedReason: string | null;
}
export interface ObjectStoreSyncStatusDto {
  readonly configured: boolean;
  readonly enabled: boolean;
  readonly paused: boolean;
  readonly phase: ObjectStorePhaseDto;
  readonly syncState: ObjectStoreSyncState;
  readonly activeRound: number | null;
  readonly saved: ObjectStoreSavedDto;
  readonly transferring: ObjectStoreTransferringDto;
  readonly pending: ObjectStorePendingDto;
  readonly complete: ObjectStoreCompleteDto;
  readonly waiting: ObjectStoreWaitingDto;
  readonly conflict: ObjectStoreConflictDto;
  readonly config: ObjectStoreConfigSummaryDto | null;
  readonly lastFailure: ObjectStoreFailureDto | null;
  readonly credentialRequired: boolean;
  readonly capabilities: ObjectStoreCapabilitiesDto;
}
export interface ObjectStoreActionOutcomeDto {
  readonly kind: ObjectStoreActionOutcomeKind;
  readonly messageKey: string;
  readonly retryable: boolean;
}
export interface ObjectStorePreviewConflictDto {
  readonly kind: string;
  readonly messageKey: string;
  readonly blocking: boolean;
  readonly digest: string | null;
  readonly path: string | null;
  readonly localIds: readonly string[];
  readonly sharedIds: readonly string[];
  readonly detail: string | null;
}
export interface ObjectStoreMappingOptionDto {
  readonly sharedSongId: string;
  readonly title: string | null;
  readonly digest: string | null;
  readonly existsLocally: boolean;
}
export interface ObjectStoreMappingCandidateDto {
  readonly localSongId: string;
  readonly title: string | null;
  readonly digest: string | null;
  readonly status: ObjectStoreMappingStatusDto;
  readonly candidates: readonly ObjectStoreMappingOptionDto[];
}
export interface ObjectStorePathCollisionDto {
  readonly path: string;
  readonly localSongId: string | null;
  readonly remoteSongId: string;
  readonly resolution: ObjectStorePathResolutionDto;
  readonly suggestedPath: string | null;
}
export interface ObjectStoreSpaceDto {
  readonly availableBytes: number | null;
  readonly requiredBytes: number;
  readonly gapBytes: number;
  readonly fits: boolean;
}
export interface ObjectStoreMergePreviewDto {
  readonly previewId: string;
  readonly reuse: ObjectStoreAmountDto;
  readonly upload: ObjectStoreAmountDto;
  readonly download: ObjectStoreAmountDto;
  readonly pendingReview: number;
  readonly conflicts: readonly ObjectStorePreviewConflictDto[];
  readonly space: ObjectStoreSpaceDto;
  readonly remoteVersion: number;
  readonly remoteGeneration: number;
  readonly initialComplete: boolean;
  readonly awaitingInitialCompletion: boolean;
  readonly hasExistingLocalSongs: boolean;
  readonly mappingCandidates: readonly ObjectStoreMappingCandidateDto[];
  readonly pathCollisions: readonly ObjectStorePathCollisionDto[];
  readonly stale: boolean;
  readonly staleReason: ObjectStoreStaleReasonDto | null;
  readonly messageKey: string;
}
export interface ObjectStoreMergeConfirmDto {
  readonly outcome: ObjectStoreActionOutcomeDto;
  readonly version: number | null;
  readonly reused: ObjectStoreAmountDto;
  readonly uploaded: ObjectStoreAmountDto;
  readonly downloaded: ObjectStoreAmountDto;
  readonly links: number;
  readonly mapped: number;
  readonly missingCount: number;
  readonly pendingCount: number;
  readonly complete: boolean;
}
export interface ObjectStoreInitialStatusDto {
  readonly scopeVersion: number;
  readonly coveredThrough: number;
  readonly publishedSongs: number;
  readonly pendingSongs: number;
  readonly pausedSongs: number;
  readonly deferredNew: number;
  readonly pendingDependents: number;
  readonly complete: boolean;
  readonly remoteVersion: number;
  readonly mode: string;
  readonly confirmedBatches: number;
}
export interface ObjectStoreInitialScopeChangeDto {
  readonly kind: string;
  readonly localSongId: string;
  readonly oldDigest: string;
  readonly newDigest: string | null;
  readonly published: boolean;
}
export interface ObjectStoreInitialDependencyDto {
  readonly key: string;
  readonly songId: string | null;
  readonly label: string;
}
export interface ObjectStoreOriginalRecoveryDto {
  readonly originalDeviceAvailable: boolean;
  readonly canTakeOver: boolean;
  readonly mode: ObjectStoreRecoveryModeDto;
  readonly titleKey: string;
  readonly explanationKey: string;
  readonly recoveryHintKey: string | null;
}
export interface ObjectStoreInitialScopeDto {
  readonly status: ObjectStoreInitialStatusDto;
  readonly changes: readonly ObjectStoreInitialScopeChangeDto[];
  readonly dependents: readonly ObjectStoreInitialDependencyDto[];
  readonly deferredNew: number;
  readonly unreadable: readonly string[];
  readonly previewId: string | null;
  readonly scopeVersion: number;
  readonly stale: boolean;
  readonly staleReason: ObjectStoreStaleReasonDto | null;
  readonly originalRecovery: ObjectStoreOriginalRecoveryDto;
  readonly messageKey: string;
}
export interface ObjectStoreInitialScopeConfirmDto {
  readonly outcome: ObjectStoreActionOutcomeDto;
  readonly status: ObjectStoreInitialStatusDto;
  readonly scopeVersion: number;
  readonly complete: boolean;
}
export interface ObjectStoreIdentityConflictDto {
  readonly localSongId: string;
  readonly title: string | null;
  readonly digest: string | null;
  readonly status: ObjectStoreMappingStatusDto;
  readonly candidates: readonly ObjectStoreMappingOptionDto[];
  readonly suggestedSharedId: string | null;
}
export interface ObjectStoreIdentityConflictsDto {
  readonly previewId: string;
  readonly items: readonly ObjectStoreIdentityConflictDto[];
  readonly totalSongs: number;
  readonly complete: boolean;
  readonly messageKey: string;
}
export interface ObjectStoreIdentityChoiceDto {
  readonly kind: string;
  readonly localSongId: string;
  readonly sharedSongId?: string | null;
}
export interface ObjectStoreIdentityResolveDto {
  readonly outcome: ObjectStoreActionOutcomeDto;
  readonly resolved: number;
  readonly remaining: number;
}
export interface ObjectStorePlaylistConflictDto {
  readonly playlistId: string;
  readonly waitingName: string;
  readonly waitingCreatedAt: number | null;
  readonly waitingCoverDigest: string | null;
  readonly localName: string | null;
  readonly localPlaylistId: string | null;
  readonly localCreatedAt: number | null;
  readonly localCoverDigest: string | null;
  readonly waitingMemberCount: number;
  readonly deferredMemberCount: number;
  readonly hiddenMemberCount: number;
  readonly reason: string;
  readonly messageKey: string;
  readonly suggestedName: string | null;
}
export interface ObjectStorePlaylistConflictsDto {
  readonly conflicts: readonly ObjectStorePlaylistConflictDto[];
  readonly messageKey: string;
}
export interface ObjectStorePlaylistResolveDto {
  readonly outcome: ObjectStoreActionOutcomeDto;
  readonly playlistId: string;
  readonly appliedName: string | null;
  readonly remaining: number;
}
export interface ObjectStoreRecordSummaryDto {
  readonly kind: string;
  readonly objectId: string;
  readonly label: string;
  readonly detail: string | null;
}
export interface ObjectStoreDeletionReviewDto {
  readonly reviewId: string;
  readonly keyKind: string;
  readonly localId: string;
  readonly sharedId: string | null;
  readonly state: string;
  readonly observed: readonly ObjectStoreRecordSummaryDto[];
  readonly current: readonly ObjectStoreRecordSummaryDto[];
  readonly changed: boolean;
  readonly changedCount: number;
  readonly messageKey: string;
}
export interface ObjectStoreDeletionReviewsDto {
  readonly reviews: readonly ObjectStoreDeletionReviewDto[];
  readonly messageKey: string;
}
export interface ObjectStoreDeletionResolveDto {
  readonly outcome: ObjectStoreActionOutcomeDto;
  readonly review: ObjectStoreDeletionReviewDto | null;
  readonly messageKey: string;
}
export interface ObjectStorePriorWriterTerminalDto {
  readonly result: string;
  readonly batchId: number;
  readonly resultVersion: number;
}
export interface ObjectStorePriorWriterDifferenceDto {
  readonly kind: string;
  readonly objectId: string | null;
  readonly localValue: string | null;
  readonly remoteValue: string | null;
  readonly summary: string;
  readonly detail: string | null;
}
export interface ObjectStorePriorWriterDto {
  readonly writerId: string;
  readonly pending: boolean;
  readonly retainedPendingOperations: number;
  readonly frozenBatchId: number | null;
  readonly terminal: ObjectStorePriorWriterTerminalDto | null;
  readonly accepted: boolean;
  readonly differences: readonly ObjectStorePriorWriterDifferenceDto[];
  readonly messageKey: string;
}
export interface ObjectStorePriorWritersDto {
  readonly writers: readonly ObjectStorePriorWriterDto[];
  readonly messageKey: string;
}
export interface ObjectStorePriorWriterResolveDto {
  readonly outcome: ObjectStoreActionOutcomeDto;
  readonly writerId: string;
  readonly accepted: boolean;
  readonly messageKey: string;
}
export interface ObjectStoreRepairFailureDto {
  readonly libraryId: string;
  readonly generation: number;
  readonly rootVersion: number;
  readonly digest: string;
  readonly byteLen: number;
  readonly physicalKey: string;
  readonly reason: ObjectStoreRepairReasonDto;
}
export interface ObjectStoreRepairInspectionDto {
  readonly inspectionId: string;
  readonly target: ObjectStoreRepairTargetDto;
  readonly failure: ObjectStoreRepairFailureDto | null;
  readonly referenceState: string;
  readonly remoteState: string;
  readonly localState: string;
  readonly trusted: boolean;
  readonly canRepair: boolean;
  readonly action: string;
  readonly requiredSpaceBytes: number | null;
  readonly permissionLost: boolean;
  readonly unavailable: boolean;
  readonly messageKey: string;
}
export interface ObjectStoreRepairOutcomeDto {
  readonly outcome: ObjectStoreActionOutcomeDto;
  readonly status: string;
  readonly created: boolean | null;
  readonly messageKey: string;
  readonly requiredSpaceBytes: number | null;
  readonly permissionLost: boolean;
  readonly unavailable: boolean;
  readonly rootVersion: number | null;
  readonly digest: string;
}
export interface ObjectStoreSpaceAmountDto {
  readonly objects: number;
  readonly bytes: number;
}
export interface ObjectStoreInventoryRootDto {
  readonly libraryId: string;
  readonly generation: number;
  readonly version: number;
  readonly publishId: string;
  readonly resourceSpaceId: string;
  readonly mode: string;
  readonly maintenanceTaskId: string | null;
  readonly maintenancePurpose: string | null;
}
export interface ObjectStoreLocalUsageDto {
  readonly effective: ObjectStoreSpaceAmountDto;
  readonly protected: ObjectStoreSpaceAmountDto;
  readonly reclaimable: ObjectStoreSpaceAmountDto;
  readonly unknown: ObjectStoreSpaceAmountDto;
  readonly trash: ObjectStoreSpaceAmountDto;
  readonly pendingConflicts: number;
  readonly complete: boolean;
}
export interface ObjectStoreOrphanDto {
  readonly key: string;
  readonly kind: string;
  readonly bytes: number;
  readonly category: string;
  readonly protection: string | null;
}
export interface ObjectStoreCleanupCandidateDto {
  readonly key: string;
  readonly kind: string;
  readonly byteLen: number;
  readonly modifiedEpochSecs: number | null;
}
export interface ObjectStoreUnknownObjectDto {
  readonly key: string;
  readonly bytes: number;
}
export interface ObjectStoreClaimsUsageDto {
  readonly held: number;
  readonly complete: number;
  readonly abandoned: number;
  readonly bytes: number;
}
export interface ObjectStoreMultipartUsageDto {
  readonly uploads: number | null;
  readonly bytes: number | null;
}
export interface ObjectStoreVersionUsageDto {
  readonly state: string;
  readonly entries: ObjectStoreSpaceAmountDto | null;
  readonly history: ObjectStoreSpaceAmountDto | null;
}
export interface ObjectStoreSpaceCostsDto {
  readonly incompleteMultipart: ObjectStoreMultipartUsageDto;
  readonly claims: ObjectStoreClaimsUsageDto;
  readonly historicalPages: ObjectStoreSpaceAmountDto;
  readonly oldOriginals: ObjectStoreSpaceAmountDto;
  readonly probes: ObjectStoreSpaceAmountDto;
  readonly bucketVersions: ObjectStoreVersionUsageDto;
}
export interface ObjectStorePhysicalUsageDto {
  readonly visibleLogicalBytes: number | null;
  readonly historicalVersionBytes: number | null;
  readonly incompleteMultipartBytes: number | null;
  readonly totalPhysicalBytes: number | null;
  readonly versioning: string;
}
export interface ObjectStoreRemoteInventoryDto {
  readonly effective: ObjectStoreSpaceAmountDto;
  readonly protected: ObjectStoreSpaceAmountDto;
  readonly reclaimable: ObjectStoreSpaceAmountDto;
  readonly unknown: ObjectStoreSpaceAmountDto;
  readonly orphans: readonly ObjectStoreOrphanDto[];
  readonly candidates: readonly ObjectStoreCleanupCandidateDto[];
  readonly unknownKeys: readonly ObjectStoreUnknownObjectDto[];
  readonly costs: ObjectStoreSpaceCostsDto;
  readonly physical: ObjectStorePhysicalUsageDto;
}
export interface ObjectStoreInventoryDto {
  readonly previewId: string;
  readonly complete: boolean;
  readonly failure: ObjectStoreFailureDto | null;
  readonly root: ObjectStoreInventoryRootDto;
  readonly local: ObjectStoreLocalUsageDto | null;
  readonly remote: ObjectStoreRemoteInventoryDto;
  readonly limitations: readonly string[];
  readonly cleanupAvailable: boolean;
  readonly unsupportedReason: string | null;
  readonly messageKey: string;
}
export interface ObjectStoreIssuedDeleteDto {
  readonly key: string;
  readonly result: string;
}
export interface ObjectStoreCleanupReportDto {
  readonly outcome: ObjectStoreActionOutcomeDto;
  readonly taskId: string | null;
  readonly issued: readonly ObjectStoreIssuedDeleteDto[];
  readonly pending: readonly string[];
  readonly remaining: readonly string[];
  readonly stop: string | null;
  readonly released: boolean;
  readonly recoveryRequired: boolean;
  readonly rootChanged: boolean;
  readonly generationChanged: boolean;
  readonly messageKey: string;
}
export interface ObjectStoreConfigureRequest {
  readonly origin: string;
  readonly region: string;
  readonly bucket: string;
  readonly prefix: string;
  readonly addressing: ObjectStoreAddressingDto;
  readonly syncAccessKeyId: string;
  readonly syncSecretAccessKey: string;
  readonly maintenanceAccessKeyId?: string | null;
  readonly maintenanceSecretAccessKey?: string | null;
  readonly enable?: boolean | null;
}
export interface ObjectStorePreviewRequest {
  readonly provenance?: ObjectStoreProvenanceDto | null;
  readonly availableBytes?: number | null;
}
export interface ObjectStoreSyncCommandArguments {
  readonly object_store_sync_status: [args?: Record<string, never>];
  readonly object_store_sync_configure: [args: { request: ObjectStoreConfigureRequest }];
  readonly object_store_sync_enable: [args?: Record<string, never>];
  readonly object_store_sync_disable: [args?: Record<string, never>];
  readonly object_store_sync_pause: [args?: Record<string, never>];
  readonly object_store_sync_resume: [args?: Record<string, never>];
  readonly object_store_sync_cancel: [args?: Record<string, never>];
  readonly object_store_sync_now: [args?: Record<string, never>];
  readonly object_store_sync_retry: [args?: Record<string, never>];
  readonly object_store_sync_unbind: [args?: Record<string, never>];
  readonly object_store_sync_preview: [args?: ObjectStorePreviewRequest];
  readonly object_store_sync_preview_confirm: [args: { previewId: string }];
  readonly object_store_sync_preview_cancel: [args: { previewId: string }];
  readonly object_store_sync_initial_scope: [args?: Record<string, never>];
  readonly object_store_sync_initial_scope_confirm: [args: { previewId: string; scopeVersion: number }];
  readonly object_store_sync_identity_conflicts: [args?: Record<string, never>];
  readonly object_store_sync_identity_resolve: [args: { previewId: string; choices: readonly ObjectStoreIdentityChoiceDto[] }];
  readonly object_store_sync_playlist_conflicts: [args?: Record<string, never>];
  readonly object_store_sync_playlist_rename: [args: { playlistId: string; name: string }];
  readonly object_store_sync_deletion_reviews: [args?: Record<string, never>];
  readonly object_store_sync_deletion_resolve: [args: { reviewId: string; decision: ObjectStoreDeletionDecisionDto }];
  readonly object_store_sync_prior_writers: [args?: Record<string, never>];
  readonly object_store_sync_prior_writer_resolve: [args: { writerId: string; decision: ObjectStorePriorWriterDecisionDto }];
  readonly object_store_sync_repair_inspect: [args: { target: ObjectStoreRepairTargetDto }];
  readonly object_store_sync_repair_confirm: [args: { inspectionId: string; confirm: boolean }];
  readonly object_store_sync_inventory: [args?: Record<string, never>];
  readonly object_store_sync_inventory_cleanup: [args: { previewId: string; selection: ObjectStoreCleanupSelectionDto; confirm: boolean }];
}

"
}
