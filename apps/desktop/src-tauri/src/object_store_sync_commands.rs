//! Typed Tauri commands for object-store library sync.
//!
//! Commands only validate/forward typed DTOs to the desktop service and emit
//! redacted status snapshots. Credentials, signed URLs and absolute paths never
//! appear in command responses or events.

#![allow(clippy::needless_pass_by_value)]

use std::sync::Arc;

use echo_desktop::ipc::events;
use echo_desktop::ipc::object_store_sync::{
    ObjectStoreCleanupReportDto, ObjectStoreCleanupRequest, ObjectStoreCleanupSelectionDto,
    ObjectStoreConfigureRequest, ObjectStoreDeletionDecisionDto, ObjectStoreDeletionResolveDto,
    ObjectStoreDeletionResolveRequest, ObjectStoreDeletionReviewsDto,
    ObjectStoreIdentityConflictsDto, ObjectStoreIdentityResolveDto,
    ObjectStoreIdentityResolveRequest, ObjectStoreInitialScopeConfirmDto,
    ObjectStoreInitialScopeDto, ObjectStoreInventoryDto, ObjectStoreMergeConfirmDto,
    ObjectStoreMergePreviewDto, ObjectStorePlaylistConflictsDto, ObjectStorePlaylistRenameRequest,
    ObjectStorePlaylistResolveDto, ObjectStorePreviewRequest, ObjectStorePriorWriterDecisionDto,
    ObjectStorePriorWriterResolveDto, ObjectStorePriorWriterResolveRequest,
    ObjectStorePriorWritersDto, ObjectStoreRepairConfirmRequest, ObjectStoreRepairInspectionDto,
    ObjectStoreRepairOutcomeDto, ObjectStoreRepairTargetDto, ObjectStoreSyncStatusDto,
};
use echo_desktop::ipc::IpcErrorDto;
use echo_desktop::runtime::object_store::{
    ipc_error, ObjectStoreSyncError, ObjectStoreSyncService,
};
use tauri::{Emitter, State};

async fn run<T: Send + 'static>(
    app: tauri::AppHandle,
    service: Arc<ObjectStoreSyncService>,
    action: impl FnOnce(&ObjectStoreSyncService) -> Result<T, ObjectStoreSyncError> + Send + 'static,
) -> Result<T, IpcErrorDto> {
    let worker = Arc::clone(&service);
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        let result = action(&worker);
        let status = worker.status();
        (result, status)
    })
    .await
    .unwrap_or_else(|_| {
        (
            Err(ObjectStoreSyncError::Backend {
                code: "unavailable",
                message_key: "objectStoreSync.runtimeUnavailable",
                retryable: true,
            }),
            service.status(),
        )
    });
    let (result, status) = outcome;
    let _ = app.emit(events::OBJECT_STORE_SYNC_STATUS_EVENT, &status);
    result.map_err(ipc_error)
}

#[tauri::command]
pub async fn object_store_sync_status(
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStoreSyncStatusDto, IpcErrorDto> {
    let worker = Arc::clone(&service);
    tauri::async_runtime::spawn_blocking(move || worker.status())
        .await
        .map_err(|_| {
            ipc_error(ObjectStoreSyncError::Backend {
                code: "unavailable",
                message_key: "objectStoreSync.runtimeUnavailable",
                retryable: true,
            })
        })
}

#[tauri::command]
pub async fn object_store_sync_configure(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
    request: ObjectStoreConfigureRequest,
) -> Result<ObjectStoreSyncStatusDto, IpcErrorDto> {
    run(app, Arc::clone(&service), move |service| {
        service.configure(request)
    })
    .await
}

#[tauri::command]
pub async fn object_store_sync_enable(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStoreSyncStatusDto, IpcErrorDto> {
    run(app, Arc::clone(&service), ObjectStoreSyncService::enable).await
}

#[tauri::command]
pub async fn object_store_sync_disable(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStoreSyncStatusDto, IpcErrorDto> {
    run(app, Arc::clone(&service), ObjectStoreSyncService::disable).await
}

#[tauri::command]
pub async fn object_store_sync_pause(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStoreSyncStatusDto, IpcErrorDto> {
    run(app, Arc::clone(&service), |service| Ok(service.pause())).await
}

#[tauri::command]
pub async fn object_store_sync_resume(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStoreSyncStatusDto, IpcErrorDto> {
    run(app, Arc::clone(&service), ObjectStoreSyncService::resume).await
}

#[tauri::command]
pub async fn object_store_sync_cancel(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStoreSyncStatusDto, IpcErrorDto> {
    run(app, Arc::clone(&service), |service| Ok(service.cancel())).await
}

#[tauri::command]
pub async fn object_store_sync_now(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStoreSyncStatusDto, IpcErrorDto> {
    run(app, Arc::clone(&service), ObjectStoreSyncService::sync_now).await
}

#[tauri::command]
pub async fn object_store_sync_retry(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStoreSyncStatusDto, IpcErrorDto> {
    run(app, Arc::clone(&service), ObjectStoreSyncService::retry).await
}

#[tauri::command]
pub async fn object_store_sync_unbind(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStoreSyncStatusDto, IpcErrorDto> {
    run(app, Arc::clone(&service), ObjectStoreSyncService::unbind).await
}

#[tauri::command]
pub async fn object_store_sync_preview(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
    provenance: Option<echo_desktop::ipc::object_store_sync::ObjectStoreProvenanceDto>,
    available_bytes: Option<u64>,
) -> Result<ObjectStoreMergePreviewDto, IpcErrorDto> {
    let request = ObjectStorePreviewRequest {
        provenance,
        available_bytes,
    };
    run(app, Arc::clone(&service), move |service| {
        service.preview(request)
    })
    .await
}

#[tauri::command]
pub async fn object_store_sync_preview_confirm(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
    preview_id: String,
) -> Result<ObjectStoreMergeConfirmDto, IpcErrorDto> {
    run(app, Arc::clone(&service), move |service| {
        service.preview_confirm(preview_id)
    })
    .await
}

#[tauri::command]
pub async fn object_store_sync_preview_cancel(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
    preview_id: String,
) -> Result<echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeDto, IpcErrorDto> {
    run(app, Arc::clone(&service), move |service| {
        service.preview_cancel(preview_id)
    })
    .await
}

#[tauri::command]
pub async fn object_store_sync_initial_scope(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStoreInitialScopeDto, IpcErrorDto> {
    run(
        app,
        Arc::clone(&service),
        ObjectStoreSyncService::initial_scope,
    )
    .await
}

#[tauri::command]
pub async fn object_store_sync_initial_scope_confirm(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
    preview_id: String,
    scope_version: u64,
) -> Result<ObjectStoreInitialScopeConfirmDto, IpcErrorDto> {
    run(app, Arc::clone(&service), move |service| {
        service.initial_scope_confirm(preview_id, scope_version)
    })
    .await
}

#[tauri::command]
pub async fn object_store_sync_identity_conflicts(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStoreIdentityConflictsDto, IpcErrorDto> {
    run(
        app,
        Arc::clone(&service),
        ObjectStoreSyncService::identity_conflicts,
    )
    .await
}

#[tauri::command]
pub async fn object_store_sync_identity_resolve(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
    preview_id: String,
    choices: Vec<echo_desktop::ipc::object_store_sync::ObjectStoreIdentityChoiceDto>,
) -> Result<ObjectStoreIdentityResolveDto, IpcErrorDto> {
    let request = ObjectStoreIdentityResolveRequest {
        preview_id,
        choices,
    };
    run(app, Arc::clone(&service), move |service| {
        service.identity_resolve(request)
    })
    .await
}

#[tauri::command]
pub async fn object_store_sync_playlist_conflicts(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStorePlaylistConflictsDto, IpcErrorDto> {
    run(
        app,
        Arc::clone(&service),
        ObjectStoreSyncService::playlist_conflicts,
    )
    .await
}

#[tauri::command]
pub async fn object_store_sync_playlist_rename(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
    playlist_id: String,
    name: String,
) -> Result<ObjectStorePlaylistResolveDto, IpcErrorDto> {
    let request = ObjectStorePlaylistRenameRequest { playlist_id, name };
    run(app, Arc::clone(&service), move |service| {
        service.playlist_rename(request)
    })
    .await
}

#[tauri::command]
pub async fn object_store_sync_deletion_reviews(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStoreDeletionReviewsDto, IpcErrorDto> {
    run(
        app,
        Arc::clone(&service),
        ObjectStoreSyncService::deletion_reviews,
    )
    .await
}

#[tauri::command]
pub async fn object_store_sync_deletion_resolve(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
    review_id: String,
    decision: ObjectStoreDeletionDecisionDto,
) -> Result<ObjectStoreDeletionResolveDto, IpcErrorDto> {
    let request = ObjectStoreDeletionResolveRequest {
        review_id,
        decision,
    };
    run(app, Arc::clone(&service), move |service| {
        service.deletion_resolve(request)
    })
    .await
}

#[tauri::command]
pub async fn object_store_sync_prior_writers(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStorePriorWritersDto, IpcErrorDto> {
    run(
        app,
        Arc::clone(&service),
        ObjectStoreSyncService::prior_writers,
    )
    .await
}

#[tauri::command]
pub async fn object_store_sync_prior_writer_resolve(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
    writer_id: String,
    decision: ObjectStorePriorWriterDecisionDto,
) -> Result<ObjectStorePriorWriterResolveDto, IpcErrorDto> {
    let request = ObjectStorePriorWriterResolveRequest {
        writer_id,
        decision,
    };
    run(app, Arc::clone(&service), move |service| {
        service.prior_writer_resolve(request)
    })
    .await
}

#[tauri::command]
pub async fn object_store_sync_repair_inspect(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
    target: ObjectStoreRepairTargetDto,
) -> Result<ObjectStoreRepairInspectionDto, IpcErrorDto> {
    run(app, Arc::clone(&service), move |service| {
        service.repair_inspect(target)
    })
    .await
}

#[tauri::command]
pub async fn object_store_sync_repair_confirm(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
    inspection_id: String,
    confirm: bool,
) -> Result<ObjectStoreRepairOutcomeDto, IpcErrorDto> {
    let request = ObjectStoreRepairConfirmRequest {
        inspection_id,
        confirm,
    };
    run(app, Arc::clone(&service), move |service| {
        service.repair_confirm(request)
    })
    .await
}

#[tauri::command]
pub async fn object_store_sync_inventory(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
) -> Result<ObjectStoreInventoryDto, IpcErrorDto> {
    run(app, Arc::clone(&service), ObjectStoreSyncService::inventory).await
}

#[tauri::command]
pub async fn object_store_sync_inventory_cleanup(
    app: tauri::AppHandle,
    service: State<'_, Arc<ObjectStoreSyncService>>,
    preview_id: String,
    selection: ObjectStoreCleanupSelectionDto,
    confirm: bool,
) -> Result<ObjectStoreCleanupReportDto, IpcErrorDto> {
    let request = ObjectStoreCleanupRequest {
        preview_id,
        selection,
        confirm,
    };
    run(app, Arc::clone(&service), move |service| {
        service.inventory_cleanup(request)
    })
    .await
}
