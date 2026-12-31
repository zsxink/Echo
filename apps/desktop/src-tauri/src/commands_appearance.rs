//! Built-in appearance commands and their post-commit change notification.
#![allow(clippy::needless_pass_by_value)] // Tauri extracts owned command arguments across IPC.

use std::sync::Arc;

use echo_desktop::ipc::{appearance::AppearanceSelection, events, IpcErrorDto};
use echo_desktop::platform::local_state::{
    AppearanceSelection as StoredAppearanceSelection, AppearanceThemeId, DesktopStateStore,
    ImmersiveBackgroundStyle, StateError,
};
use tauri::{AppHandle, Emitter, Runtime, State};

fn invalid_value(message_key: &'static str, field: &str) -> IpcErrorDto {
    IpcErrorDto::new(
        "validation",
        message_key,
        false,
        None,
        Some(field.to_owned()),
    )
}

fn parse_theme(theme_id: &str) -> Result<AppearanceThemeId, IpcErrorDto> {
    match theme_id {
        "echo-vinyl" => Ok(AppearanceThemeId::EchoVinyl),
        "echo-square" => Ok(AppearanceThemeId::EchoSquare),
        _ => Err(invalid_value("appearance.invalidTheme", "themeId")),
    }
}

fn parse_background_style(style: &str) -> Result<ImmersiveBackgroundStyle, IpcErrorDto> {
    match style {
        "light" => Ok(ImmersiveBackgroundStyle::Light),
        "dark" => Ok(ImmersiveBackgroundStyle::Dark),
        _ => Err(invalid_value("appearance.invalidBackgroundStyle", "style")),
    }
}

const fn state_error(error: &StateError, message_key: &'static str) -> IpcErrorDto {
    match error {
        StateError::FutureAppearanceVersion => IpcErrorDto::new(
            "conflict",
            "appearance.futureSchemaVersion",
            false,
            None,
            None,
        ),
        StateError::Io(_) | StateError::Serialize(_) => {
            IpcErrorDto::new("io", message_key, true, None, None)
        }
    }
}

fn publish_committed<R: Runtime>(
    app: &AppHandle<R>,
    selection: StoredAppearanceSelection,
) -> AppearanceSelection {
    let selection = AppearanceSelection::from(selection);
    let _ = app.emit(events::APPEARANCE_CHANGED_EVENT, &selection);
    selection
}

/// Return the safe local appearance and any recovery diagnostic without writing.
#[tauri::command]
pub fn get_appearance_state(
    local_state: State<'_, Arc<DesktopStateStore>>,
) -> Result<AppearanceSelection, IpcErrorDto> {
    local_state
        .appearance_state()
        .map(AppearanceSelection::from)
        .map_err(|error| state_error(&error, "appearance.unavailable"))
}

/// Commit a built-in theme ID, then publish the same authoritative selection.
#[tauri::command]
pub fn set_appearance_theme<R: Runtime>(
    app: AppHandle<R>,
    local_state: State<'_, Arc<DesktopStateStore>>,
    theme_id: String,
) -> Result<AppearanceSelection, IpcErrorDto> {
    let theme_id = parse_theme(&theme_id)?;
    let committed = local_state
        .set_appearance_theme(theme_id)
        .map_err(|error| state_error(&error, "appearance.unsaved"))?;
    Ok(publish_committed(&app, committed))
}

/// Commit the independent immersive background style, then publish its selection.
#[tauri::command]
pub fn set_immersive_background_style<R: Runtime>(
    app: AppHandle<R>,
    local_state: State<'_, Arc<DesktopStateStore>>,
    style: String,
) -> Result<AppearanceSelection, IpcErrorDto> {
    let style = parse_background_style(&style)?;
    let committed = local_state
        .set_immersive_background_style(style)
        .map_err(|error| state_error(&error, "appearance.unsaved"))?;
    Ok(publish_committed(&app, committed))
}

#[cfg(test)]
mod tests;
