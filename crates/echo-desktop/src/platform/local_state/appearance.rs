//! Versioned built-in theme selection and immersive background preference.
//!
//! The persisted slot is deliberately limited to stable IDs. Complete theme
//! definitions remain in the frontend registry, while this module owns safe
//! recovery and atomic storage of the local selection.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{DesktopStateStore, StateError};

/// The current on-disk appearance slot schema.
pub const APPEARANCE_SCHEMA_VERSION: u32 = 1;

/// Stable identifier of a built-in theme definition.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppearanceThemeId {
    /// The vinyl artwork theme used for first launch and safe recovery.
    #[default]
    EchoVinyl,
    /// The square artwork theme.
    EchoSquare,
}

/// Light or dark presentation of the immersive playback surfaces.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImmersiveBackgroundStyle {
    /// Follow the artwork with a light surface and paired foreground.
    #[default]
    Light,
    /// Follow the artwork with a dark surface and paired foreground.
    Dark,
}

/// The two local choices needed to resolve a complete built-in appearance.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearanceSelection {
    /// Stable ID resolved against the frontend built-in theme registry.
    pub selected_theme_id: AppearanceThemeId,
    /// Independent light/dark preference for immersive surfaces.
    pub immersive_background_style: ImmersiveBackgroundStyle,
}

/// A resolved appearance plus any slot-local recovery diagnostic.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AppearanceStoreState {
    /// Safe selection after applying any required field fallback.
    pub selection: AppearanceSelection,
    /// Slot-local diagnostic; unrelated desktop fields are not implicated.
    pub recovery_reason: Option<String>,
}

#[derive(Debug, Default)]
struct DecodedAppearance {
    state: AppearanceStoreState,
    protect_writes: bool,
}

impl DecodedAppearance {
    fn recovered(reason: &str, protect_writes: bool) -> Self {
        Self {
            state: AppearanceStoreState {
                recovery_reason: Some(reason.to_owned()),
                ..AppearanceStoreState::default()
            },
            protect_writes,
        }
    }
}

impl DesktopStateStore {
    /// Restore the local appearance without writing recovered values to disk.
    ///
    /// Missing slots return the defaults without a diagnostic. Invalid v1
    /// fields fall back independently; a future schema falls back as a whole
    /// and remains protected from writes by this version.
    ///
    /// # Errors
    ///
    /// Propagates only storage I/O failures. Invalid persisted content is
    /// reported through [`AppearanceStoreState::recovery_reason`].
    pub fn appearance_state(&self) -> Result<AppearanceStoreState, StateError> {
        let Some(bytes) = self.read_bytes()? else {
            return Ok(AppearanceStoreState::default());
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            return Ok(DecodedAppearance::recovered("invalid desktop-state JSON", false).state);
        };
        if !value.is_object() {
            return Ok(DecodedAppearance::recovered("desktop-state is not an object", false).state);
        }
        Ok(decode_appearance(value.get("appearance")).state)
    }

    /// Atomically save a built-in theme selection after a successful commit.
    ///
    /// The background preference, unrelated slots, and unknown fields are
    /// preserved. An invalid current slot may be repaired by this explicit
    /// selection; a future-version slot is never overwritten.
    ///
    /// # Errors
    ///
    /// Returns [`StateError::FutureAppearanceVersion`] when the slot belongs
    /// to a newer application, or an I/O/serialization error without changing
    /// the previously committed file.
    pub fn set_appearance_theme(
        &self,
        theme_id: AppearanceThemeId,
    ) -> Result<AppearanceSelection, StateError> {
        self.mutate_appearance(|selection| selection.selected_theme_id = theme_id)
    }

    /// Atomically save the immersive background style after a successful commit.
    ///
    /// # Errors
    ///
    /// As [`Self::set_appearance_theme`].
    pub fn set_immersive_background_style(
        &self,
        style: ImmersiveBackgroundStyle,
    ) -> Result<AppearanceSelection, StateError> {
        self.mutate_appearance(|selection| selection.immersive_background_style = style)
    }

    fn mutate_appearance(
        &self,
        edit: impl FnOnce(&mut AppearanceSelection),
    ) -> Result<AppearanceSelection, StateError> {
        self.mutate_with(|raw| {
            let decoded = decode_appearance(raw.appearance.as_ref());
            if decoded.protect_writes {
                return Err(StateError::FutureAppearanceVersion);
            }

            let mut selection = decoded.state.selection;
            edit(&mut selection);
            let mut object = match raw.appearance.take() {
                Some(Value::Object(object)) => object,
                _ => Map::new(),
            };
            object.insert(
                "schemaVersion".to_owned(),
                Value::from(APPEARANCE_SCHEMA_VERSION),
            );
            object.insert(
                "selectedThemeId".to_owned(),
                serde_json::to_value(selection.selected_theme_id)
                    .map_err(|error| StateError::Serialize(error.to_string()))?,
            );
            object.insert(
                "immersiveBackgroundStyle".to_owned(),
                serde_json::to_value(selection.immersive_background_style)
                    .map_err(|error| StateError::Serialize(error.to_string()))?,
            );
            raw.appearance = Some(Value::Object(object));
            Ok(selection)
        })
    }
}

fn decode_appearance(raw: Option<&Value>) -> DecodedAppearance {
    let Some(raw) = raw else {
        return DecodedAppearance::default();
    };
    let Some(object) = raw.as_object() else {
        return DecodedAppearance::recovered("invalid appearance preference", false);
    };
    match object.get("schemaVersion").and_then(Value::as_u64) {
        Some(version) if version == u64::from(APPEARANCE_SCHEMA_VERSION) => {}
        Some(version) if version > u64::from(APPEARANCE_SCHEMA_VERSION) => {
            return DecodedAppearance::recovered("future appearance schema version", true);
        }
        _ => return DecodedAppearance::recovered("invalid appearance preference", false),
    }

    let selected_theme_id = object
        .get("selectedThemeId")
        .and_then(|value| AppearanceThemeId::deserialize(value).ok());
    let immersive_background_style = object
        .get("immersiveBackgroundStyle")
        .and_then(|value| ImmersiveBackgroundStyle::deserialize(value).ok());
    let mut reasons = Vec::new();
    if selected_theme_id.is_none() {
        reasons.push("invalid appearance selectedThemeId");
    }
    if immersive_background_style.is_none() {
        reasons.push("invalid appearance immersiveBackgroundStyle");
    }

    DecodedAppearance {
        state: AppearanceStoreState {
            selection: AppearanceSelection {
                selected_theme_id: selected_theme_id.unwrap_or_default(),
                immersive_background_style: immersive_background_style.unwrap_or_default(),
            },
            recovery_reason: if reasons.is_empty() {
                None
            } else {
                Some(reasons.join("; "))
            },
        },
        protect_writes: false,
    }
}
