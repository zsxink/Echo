import type {
  ObjectStoreActionOutcomeDto,
  ObjectStoreCapabilitiesDto,
  ObjectStoreCleanupReportDto,
  ObjectStoreCompleteDto,
  ObjectStoreConfigSummaryDto,
  ObjectStoreConflictDto,
  ObjectStoreDeletionReviewsDto,
  ObjectStoreFailureDto,
  ObjectStoreIdentityConflictsDto,
  ObjectStoreInitialScopeDto,
  ObjectStoreInventoryDto,
  ObjectStoreMergeConfirmDto,
  ObjectStoreMergePreviewDto,
  ObjectStorePendingDto,
  ObjectStorePhaseDto,
  ObjectStorePlaylistConflictsDto,
  ObjectStorePriorWritersDto,
  ObjectStoreRepairInspectionDto,
  ObjectStoreRepairOutcomeDto,
  ObjectStoreSavedDto,
  ObjectStoreSyncState,
  ObjectStoreSyncStatusDto,
  ObjectStoreTransferringDto,
  ObjectStoreWaitingDto,
} from "../../ipc/ipc-types.generated";
import type { ObjectStoreSyncAdapter } from "./objectStoreSyncAdapter";

export const sampleDigest = "a".repeat(64);

export const completedOutcome = (
  messageKey = "objectStoreSync.merge.completed",
): ObjectStoreActionOutcomeDto => ({
  kind: "completed",
  messageKey,
  retryable: false,
});

export const completedCapabilities: ObjectStoreCapabilitiesDto = {
  transport: true,
  preview: true,
  initialScope: true,
  identity: true,
  playlistConflicts: true,
  deletionReviews: true,
  priorWriters: true,
  repair: true,
  inventory: true,
  cleanup: true,
  unsupportedReason: null,
};

export const configSummary: ObjectStoreConfigSummaryDto = {
  origin: "https://s3.example.com",
  region: "us-east-1",
  bucket: "echo",
  prefix: "library",
  addressing: "path",
  hasSyncCredential: true,
  hasMaintenanceCredential: true,
};

export interface StatusOverrides {
  readonly configured?: boolean;
  readonly enabled?: boolean;
  readonly paused?: boolean;
  readonly phase?: ObjectStorePhaseDto;
  readonly syncState?: ObjectStoreSyncState;
  readonly activeRound?: number | null;
  readonly saved?: Partial<ObjectStoreSavedDto>;
  readonly transferring?: Partial<ObjectStoreTransferringDto>;
  readonly pending?: Partial<ObjectStorePendingDto>;
  readonly complete?: Partial<ObjectStoreCompleteDto>;
  readonly waiting?: Partial<ObjectStoreWaitingDto>;
  readonly conflict?: Partial<ObjectStoreConflictDto>;
  readonly config?: ObjectStoreConfigSummaryDto | null;
  readonly lastFailure?: ObjectStoreFailureDto | null;
  readonly credentialRequired?: boolean;
  readonly capabilities?: Partial<ObjectStoreCapabilitiesDto>;
}

export function makeStatus(overrides: StatusOverrides = {}): ObjectStoreSyncStatusDto {
  const saved: ObjectStoreSavedDto = { plays: 2, operations: 3, ...overrides.saved };
  const transferring: ObjectStoreTransferringDto = {
    active: true,
    roundId: 7,
    pendingOperations: 2,
    pendingCandidates: 1,
    pendingIncoming: 3,
    ...overrides.transferring,
  };
  const pending: ObjectStorePendingDto = {
    operations: 4,
    candidates: 5,
    incoming: 6,
    frozenBatch: true,
    confirmedBatch: 8,
    waitingUploads: 2,
    conflicts: 1,
    ...overrides.pending,
  };
  const complete: ObjectStoreCompleteDto = {
    version: 9,
    observedVersion: 9,
    offlineComplete: true,
    ...overrides.complete,
  };
  const waiting: ObjectStoreWaitingDto = {
    waitingUploads: 0,
    eligible: false,
    reason: null,
    timeoutTakeoverAvailable: false,
    canRetry: true,
    messageKey: "objectStoreSync.waiting.none",
    ...overrides.waiting,
  };
  const conflict: ObjectStoreConflictDto = {
    active: false,
    kind: null,
    canRetry: false,
    messageKey: "objectStoreSync.conflict.none",
    ...overrides.conflict,
  };
  return {
    configured: overrides.configured ?? true,
    enabled: overrides.enabled ?? true,
    paused: overrides.paused ?? false,
    phase: overrides.phase ?? "idle",
    syncState: overrides.syncState ?? "complete",
    activeRound: overrides.activeRound === undefined ? null : overrides.activeRound,
    saved,
    transferring,
    pending,
    complete,
    waiting,
    conflict,
    config: overrides.config === undefined ? configSummary : overrides.config,
    lastFailure: overrides.lastFailure === undefined ? null : overrides.lastFailure,
    credentialRequired: overrides.credentialRequired ?? false,
    capabilities: { ...completedCapabilities, ...overrides.capabilities },
  };
}

export function unconfiguredStatus(): ObjectStoreSyncStatusDto {
  return makeStatus({
    configured: false,
    enabled: false,
    phase: "unconfigured",
    syncState: "unconfigured",
    activeRound: null,
    saved: { plays: 0, operations: 0 },
    transferring: {
      active: false,
      roundId: null,
      pendingOperations: 0,
      pendingCandidates: 0,
      pendingIncoming: 0,
    },
    pending: {
      operations: 0,
      candidates: 0,
      incoming: 0,
      frozenBatch: false,
      confirmedBatch: null,
      waitingUploads: 0,
      conflicts: 0,
    },
    complete: { version: null, observedVersion: null, offlineComplete: false },
    config: null,
  });
}

export function makePreview(
  overrides: Partial<ObjectStoreMergePreviewDto> = {},
): ObjectStoreMergePreviewDto {
  return {
    previewId: "preview-1",
    reuse: { items: 2, bytes: 1000 },
    upload: { items: 3, bytes: 2_500_000 },
    download: { items: 1, bytes: 300 },
    pendingReview: 0,
    conflicts: [],
    space: { availableBytes: 10_000_000, requiredBytes: 2_501_300, gapBytes: 0, fits: true },
    remoteVersion: 4,
    remoteGeneration: 2,
    initialComplete: true,
    awaitingInitialCompletion: false,
    hasExistingLocalSongs: true,
    mappingCandidates: [],
    pathCollisions: [],
    stale: false,
    staleReason: null,
    messageKey: "objectStoreSync.merge.ready",
    ...overrides,
  };
}

export function makeConfirm(
  overrides: Partial<ObjectStoreMergeConfirmDto> = {},
): ObjectStoreMergeConfirmDto {
  return {
    outcome: completedOutcome(),
    version: 10,
    reused: { items: 2, bytes: 1000 },
    uploaded: { items: 3, bytes: 2_500_000 },
    downloaded: { items: 1, bytes: 300 },
    links: 4,
    mapped: 1,
    missingCount: 0,
    pendingCount: 0,
    complete: true,
    ...overrides,
  };
}

export function makeScope(
  overrides: Partial<ObjectStoreInitialScopeDto> = {},
): ObjectStoreInitialScopeDto {
  return {
    status: {
      scopeVersion: 3,
      coveredThrough: 10,
      publishedSongs: 8,
      pendingSongs: 2,
      pausedSongs: 1,
      deferredNew: 4,
      pendingDependents: 2,
      complete: false,
      remoteVersion: 7,
      mode: "initial",
      confirmedBatches: 2,
    },
    changes: [
      {
        kind: "replaced",
        localSongId: "song-1",
        oldDigest: sampleDigest,
        newDigest: "b".repeat(64),
        published: true,
      },
    ],
    dependents: [{ key: "playlist:1", songId: "song-1", label: "歌单 A" }],
    deferredNew: 4,
    unreadable: ["broken.flac"],
    previewId: "scope-preview",
    scopeVersion: 3,
    stale: false,
    staleReason: null,
    originalRecovery: {
      originalDeviceAvailable: false,
      canTakeOver: false,
      mode: "other_device",
      titleKey: "objectStoreSync.recovery.otherDevice",
      explanationKey: "objectStoreSync.recovery.otherDeviceExplain",
      recoveryHintKey: "objectStoreSync.recovery.hint",
    },
    messageKey: "objectStoreSync.scope.ready",
    ...overrides,
  };
}

export function makeIdentityConflicts(
  overrides: Partial<ObjectStoreIdentityConflictsDto> = {},
): ObjectStoreIdentityConflictsDto {
  return {
    previewId: "identity-preview",
    items: [
      {
        localSongId: "song-1",
        title: "歌曲一",
        digest: sampleDigest,
        status: "ambiguous",
        candidates: [
          {
            sharedSongId: "shared-1",
            title: "远端一",
            digest: sampleDigest,
            existsLocally: false,
          },
          {
            sharedSongId: "shared-2",
            title: "远端二",
            digest: sampleDigest,
            existsLocally: true,
          },
        ],
        suggestedSharedId: null,
      },
    ],
    totalSongs: 1,
    complete: false,
    messageKey: "objectStoreSync.identity.ready",
    ...overrides,
  };
}

export function makePlaylistConflicts(
  overrides: Partial<ObjectStorePlaylistConflictsDto> = {},
): ObjectStorePlaylistConflictsDto {
  return {
    conflicts: [
      {
        playlistId: "pl-1",
        waitingName: "晨跑",
        waitingCreatedAt: 1_700_000_000,
        waitingCoverDigest: "cover-waiting",
        localName: "晨跑",
        localPlaylistId: "local-pl-1",
        localCreatedAt: 1_700_000_100,
        localCoverDigest: "cover-local",
        waitingMemberCount: 5,
        deferredMemberCount: 1,
        hiddenMemberCount: 2,
        reason: "duplicate_name",
        messageKey: "objectStoreSync.playlist.duplicate",
        suggestedName: "晨跑（本机）",
      },
    ],
    messageKey: "objectStoreSync.playlist.ready",
    ...overrides,
  };
}

export function makeDeletionReview(
  overrides: Partial<ObjectStoreDeletionReviewsDto["reviews"][number]> = {},
): ObjectStoreDeletionReviewsDto["reviews"][number] {
  return {
    reviewId: "review-1",
    keyKind: "playlist",
    localId: "local-pl-1",
    sharedId: "shared-pl-1",
    state: "changed",
    observed: [{ kind: "playlist", objectId: "obs-1", label: "歌单成员", detail: "3 首" }],
    current: [{ kind: "playlist", objectId: "cur-1", label: "新增成员", detail: "歌曲 X" }],
    changed: true,
    changedCount: 2,
    messageKey: "objectStoreSync.deletion.changed",
    ...overrides,
  };
}

export function makeDeletionReviews(
  overrides: Partial<ObjectStoreDeletionReviewsDto> = {},
): ObjectStoreDeletionReviewsDto {
  return {
    reviews: [makeDeletionReview()],
    messageKey: "objectStoreSync.deletion.ready",
    ...overrides,
  };
}

export function makePriorWriters(
  overrides: Partial<ObjectStorePriorWritersDto> = {},
): ObjectStorePriorWritersDto {
  return {
    writers: [
      {
        writerId: "writer-1",
        pending: true,
        retainedPendingOperations: 3,
        frozenBatchId: 12,
        terminal: null,
        accepted: false,
        differences: [
          {
            kind: "favorite",
            objectId: "song-1",
            localValue: "喜欢",
            remoteValue: "未喜欢",
            summary: "收藏状态不同",
            detail: "旧批次无法证明终态",
          },
        ],
        messageKey: "objectStoreSync.prior.pending",
      },
    ],
    messageKey: "objectStoreSync.prior.ready",
    ...overrides,
  };
}

export function makeRepairInspection(
  overrides: Partial<ObjectStoreRepairInspectionDto> = {},
): ObjectStoreRepairInspectionDto {
  return {
    inspectionId: "inspect-1",
    target: { kind: "song", songId: "song-1" },
    failure: {
      libraryId: "lib-1",
      generation: 2,
      rootVersion: 4,
      digest: sampleDigest,
      byteLen: 1234,
      physicalKey: "objects/aa/bb",
      reason: "missing",
    },
    referenceState: "referenced",
    remoteState: "missing",
    localState: "available",
    trusted: true,
    canRepair: true,
    action: "create_and_publish",
    requiredSpaceBytes: 1234,
    permissionLost: false,
    unavailable: false,
    messageKey: "objectStoreSync.repair.ready",
    ...overrides,
  };
}

export function makeRepairOutcome(
  overrides: Partial<ObjectStoreRepairOutcomeDto> = {},
): ObjectStoreRepairOutcomeDto {
  return {
    outcome: completedOutcome("objectStoreSync.repair.completed"),
    status: "repaired",
    created: true,
    messageKey: "objectStoreSync.repair.completed",
    requiredSpaceBytes: 1234,
    permissionLost: false,
    unavailable: false,
    rootVersion: 5,
    digest: sampleDigest,
    ...overrides,
  };
}

export function makeInventory(
  overrides: Partial<ObjectStoreInventoryDto> = {},
): ObjectStoreInventoryDto {
  return {
    previewId: "inv-1",
    complete: true,
    failure: null,
    root: {
      libraryId: "lib-1",
      generation: 2,
      version: 9,
      publishId: "pub-1",
      resourceSpaceId: "space-1",
      mode: "normal",
      maintenanceTaskId: null,
      maintenancePurpose: null,
    },
    local: {
      effective: { objects: 1, bytes: 1000 },
      protected: { objects: 1, bytes: 200 },
      reclaimable: { objects: 2, bytes: 300 },
      unknown: { objects: 0, bytes: 0 },
      trash: { objects: 1, bytes: 100 },
      pendingConflicts: 1,
      complete: true,
    },
    remote: {
      effective: { objects: 3, bytes: 3000 },
      protected: { objects: 2, bytes: 2000 },
      reclaimable: { objects: 4, bytes: 4000 },
      unknown: { objects: 1, bytes: 500 },
      orphans: [
        {
          key: "orphan-1",
          kind: "object",
          bytes: 100,
          category: "orphan",
          protection: null,
        },
      ],
      candidates: [
        { key: "candidate-1", kind: "object", byteLen: 2000, modifiedEpochSecs: 1_700_000_000 },
        { key: "candidate-2", kind: "object", byteLen: 2000, modifiedEpochSecs: 1_700_000_100 },
      ],
      unknownKeys: [{ key: "unknown-1", bytes: 500 }],
      costs: {
        incompleteMultipart: { uploads: 2, bytes: 700 },
        claims: { held: 1, complete: 2, abandoned: 1, bytes: 300 },
        historicalPages: { objects: 2, bytes: 800 },
        oldOriginals: { objects: 1, bytes: 900 },
        probes: { objects: 1, bytes: 50 },
        bucketVersions: {
          state: "enabled",
          entries: { objects: 5, bytes: 5000 },
          history: { objects: 3, bytes: 1500 },
        },
      },
      physical: {
        visibleLogicalBytes: 8000,
        historicalVersionBytes: 1500,
        incompleteMultipartBytes: 700,
        totalPhysicalBytes: 10_200,
        versioning: "enabled",
      },
    },
    limitations: ["桶版本历史由存储服务统计"],
    cleanupAvailable: true,
    unsupportedReason: null,
    messageKey: "objectStoreSync.inventory.ready",
    ...overrides,
  };
}

export function makeCleanupReport(
  overrides: Partial<ObjectStoreCleanupReportDto> = {},
): ObjectStoreCleanupReportDto {
  return {
    outcome: completedOutcome("objectStoreSync.inventory.cleaned"),
    taskId: "task-1",
    issued: [{ key: "candidate-1", result: "deleted" }],
    pending: ["candidate-2"],
    remaining: ["candidate-2"],
    stop: null,
    released: true,
    recoveryRequired: false,
    rootChanged: false,
    generationChanged: false,
    messageKey: "objectStoreSync.inventory.cleaned",
    ...overrides,
  };
}

export function makeAdapter(
  overrides: Partial<ObjectStoreSyncAdapter> = {},
): ObjectStoreSyncAdapter {
  return {
    status: async () => makeStatus(),
    subscribeStatus: () => () => undefined,
    configure: async () => makeStatus(),
    enable: async () => makeStatus(),
    disable: async () => makeStatus({ enabled: false, phase: "disabled", syncState: "disabled" }),
    pause: async () => makeStatus({ paused: true, phase: "paused", syncState: "paused" }),
    resume: async () => makeStatus(),
    cancel: async () => makeStatus(),
    syncNow: async () => makeStatus(),
    retry: async () => makeStatus(),
    unbind: async () =>
      makeStatus({ configured: false, enabled: false, phase: "unbound", syncState: "unbound" }),
    preview: async () => makePreview(),
    previewConfirm: async () => makeConfirm(),
    previewCancel: async () => completedOutcome("objectStoreSync.cancelled"),
    initialScope: async () => makeScope(),
    initialScopeConfirm: async () => ({
      outcome: completedOutcome("objectStoreSync.scope.confirmed"),
      status: {
        scopeVersion: 4,
        coveredThrough: 11,
        publishedSongs: 10,
        pendingSongs: 0,
        pausedSongs: 1,
        deferredNew: 4,
        pendingDependents: 0,
        complete: true,
        remoteVersion: 8,
        mode: "initial",
        confirmedBatches: 3,
      },
      scopeVersion: 4,
      complete: true,
    }),
    identityConflicts: async () => makeIdentityConflicts(),
    identityResolve: async () => ({
      outcome: completedOutcome("objectStoreSync.identity.resolved"),
      resolved: 1,
      remaining: 0,
    }),
    playlistConflicts: async () => makePlaylistConflicts(),
    playlistRename: async (_playlistId, name) => ({
      outcome: completedOutcome("objectStoreSync.playlist.renamed"),
      playlistId: "pl-1",
      appliedName: name,
      remaining: 0,
    }),
    deletionReviews: async () => makeDeletionReviews(),
    deletionResolve: async () => ({
      outcome: completedOutcome("objectStoreSync.deletion.resolved"),
      review: null,
      messageKey: "objectStoreSync.deletion.resolved",
    }),
    priorWriters: async () => makePriorWriters(),
    priorWriterResolve: async (writerId) => ({
      outcome: completedOutcome("objectStoreSync.prior.accepted"),
      writerId,
      accepted: true,
      messageKey: "objectStoreSync.prior.accepted",
    }),
    repairInspect: async () => makeRepairInspection(),
    repairConfirm: async () => makeRepairOutcome(),
    inventory: async () => makeInventory(),
    inventoryCleanup: async () => makeCleanupReport(),
    ...overrides,
  };
}
