//! Typed appearance selection restored from or committed to local desktop state.

use serde::Serialize;

use crate::platform::local_state::{
    AppearanceSelection as StoredAppearanceSelection, AppearanceStoreState, AppearanceThemeId,
    ImmersiveBackgroundStyle,
};

/// A safe built-in appearance selection with an optional slot-local recovery diagnostic.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearanceSelection {
    /// Stable ID resolved against the frontend built-in theme registry.
    pub selected_theme_id: AppearanceThemeId,
    /// Independent light/dark preference for immersive surfaces.
    pub immersive_background_style: ImmersiveBackgroundStyle,
    /// Present only when reading persisted content required a safe fallback.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_reason: Option<String>,
}

impl From<StoredAppearanceSelection> for AppearanceSelection {
    fn from(selection: StoredAppearanceSelection) -> Self {
        Self {
            selected_theme_id: selection.selected_theme_id,
            immersive_background_style: selection.immersive_background_style,
            recovery_reason: None,
        }
    }
}

impl From<AppearanceStoreState> for AppearanceSelection {
    fn from(state: AppearanceStoreState) -> Self {
        Self {
            selected_theme_id: state.selection.selected_theme_id,
            immersive_background_style: state.selection.immersive_background_style,
            recovery_reason: state.recovery_reason,
        }
    }
}

/// Deterministic TypeScript projection, appended by the centralized generator.
pub(super) const fn typescript() -> &'static str {
    r"export type AppearanceThemeId = 'echo-vinyl' | 'echo-square';
export type ImmersiveBackgroundStyle = 'light' | 'dark';
export interface AppearanceSelection {
  readonly selectedThemeId: AppearanceThemeId;
  readonly immersiveBackgroundStyle: ImmersiveBackgroundStyle;
  readonly recoveryReason?: string | null;
}
"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_selection_includes_recovery_and_committed_selection_omits_it() {
        let restored = AppearanceSelection::from(AppearanceStoreState {
            selection: StoredAppearanceSelection {
                selected_theme_id: AppearanceThemeId::EchoSquare,
                immersive_background_style: ImmersiveBackgroundStyle::Dark,
            },
            recovery_reason: Some("future appearance schema version".to_owned()),
        });
        let json = serde_json::to_value(&restored).expect("serialize restored selection");
        assert_eq!(json["selectedThemeId"], "echo-square");
        assert_eq!(json["immersiveBackgroundStyle"], "dark");
        assert_eq!(json["recoveryReason"], "future appearance schema version");

        let committed = AppearanceSelection::from(StoredAppearanceSelection {
            selected_theme_id: AppearanceThemeId::EchoVinyl,
            immersive_background_style: ImmersiveBackgroundStyle::Light,
        });
        let json = serde_json::to_value(&committed).expect("serialize committed selection");
        assert_eq!(json["selectedThemeId"], "echo-vinyl");
        assert_eq!(json["immersiveBackgroundStyle"], "light");
        assert!(json.get("recoveryReason").is_none());
    }
}
