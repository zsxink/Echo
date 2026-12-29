//! Tauri transport for maintenance diagnostics; disk work stays off the event loop.

use echo_core::domain::ids::LibraryRootId;
use echo_desktop::ipc::maintenance_diagnostics::MaintenanceDiagnosticsDto;
use echo_desktop::ipc::IpcErrorDto;
use echo_desktop::runtime::services::AppServices;
use tauri::{AppHandle, Manager};

#[tauri::command]
pub async fn maintenance_diagnostics(
    app: AppHandle,
    root: String,
) -> Result<MaintenanceDiagnosticsDto, IpcErrorDto> {
    let root = root.parse::<LibraryRootId>().map_err(IpcErrorDto::from)?;
    tauri::async_runtime::spawn_blocking(move || {
        let services = app.state::<AppServices>();
        services
            .maintenance_diagnostics(root)
            .map_err(IpcErrorDto::from)
    })
    .await
    .unwrap_or_else(|_| {
        Err(IpcErrorDto::from(echo_core::error::Error::unavailable(
            "maintenance diagnostics",
            "diagnostic worker failed",
        )))
    })
}
