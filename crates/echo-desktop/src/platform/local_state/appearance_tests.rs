//! Appearance slot recovery, migration and atomic-mutation coverage.

use super::*;
use crate::effects::loudness::{NormalizationMode, NormalizationPreference};
use crate::effects::EffectsDocument;
use crate::effects_service::{EffectsPreferencesPort, PreferencesWrite};

fn store() -> (tempfile::TempDir, DesktopStateStore) {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("desktop-state.json");
    (
        dir,
        DesktopStateStore::new(path, PlatformCloseDefault::Other),
    )
}

fn selection(
    selected_theme_id: AppearanceThemeId,
    immersive_background_style: ImmersiveBackgroundStyle,
) -> AppearanceSelection {
    AppearanceSelection {
        selected_theme_id,
        immersive_background_style,
    }
}

fn write_document(store: &DesktopStateStore, document: &serde_json::Value) -> Vec<u8> {
    let bytes = serde_json::to_vec(document).expect("serialize seed");
    fs::write(&store.path, &bytes).expect("seed desktop state");
    bytes
}

fn read_document(store: &DesktopStateStore) -> serde_json::Value {
    serde_json::from_slice(&fs::read(&store.path).expect("read desktop state"))
        .expect("valid desktop state")
}

#[test]
fn legacy_themes_without_appearance_default_to_vinyl_without_corruption() {
    for (legacy_theme, expected_legacy) in [
        ("coral", DesktopTheme::Coral),
        ("cobalt", DesktopTheme::Cobalt),
        ("turquoise", DesktopTheme::Turquoise),
    ] {
        let (_dir, store) = store();
        let original = write_document(
            &store,
            &serde_json::json!({
                "theme": legacy_theme,
                "closeBehavior": "background",
                "window": {"x": 1, "y": 2, "width": 800, "height": 600, "maximized": false}
            }),
        );

        let state = store.appearance_state().expect("read appearance");
        assert_eq!(
            state.selection,
            selection(
                AppearanceThemeId::EchoVinyl,
                ImmersiveBackgroundStyle::Light,
            ),
            "legacy theme {legacy_theme}"
        );
        assert_eq!(state.recovery_reason, None, "legacy theme {legacy_theme}");
        let legacy = store.load().expect("read legacy state");
        assert_eq!(legacy.theme, expected_legacy, "legacy theme {legacy_theme}");
        assert!(!legacy.had_corruption, "legacy theme {legacy_theme}");
        assert_eq!(
            fs::read(&store.path).expect("unchanged bytes"),
            original,
            "legacy theme {legacy_theme}"
        );
    }
}

#[test]
fn both_themes_and_background_styles_round_trip_through_new_store_instances() {
    let (_dir, store) = store();
    for theme in [AppearanceThemeId::EchoVinyl, AppearanceThemeId::EchoSquare] {
        for style in [
            ImmersiveBackgroundStyle::Light,
            ImmersiveBackgroundStyle::Dark,
        ] {
            let committed = store.set_appearance_theme(theme).expect("save theme");
            assert_eq!(committed.selected_theme_id, theme);
            let committed = store
                .set_immersive_background_style(style)
                .expect("save background");
            assert_eq!(committed, selection(theme, style));

            let raw = read_document(&store);
            assert_eq!(raw["appearance"]["schemaVersion"], 1);
            assert_eq!(
                raw["appearance"]["selectedThemeId"],
                serde_json::to_value(theme).expect("theme JSON")
            );
            assert_eq!(
                raw["appearance"]["immersiveBackgroundStyle"],
                serde_json::to_value(style).expect("style JSON")
            );

            let reloaded = DesktopStateStore::new(store.path.clone(), PlatformCloseDefault::Other);
            let state = reloaded.appearance_state().expect("reload appearance");
            assert_eq!(state.selection, selection(theme, style));
            assert_eq!(state.recovery_reason, None);
        }
    }
}

#[test]
fn invalid_v1_fields_fall_back_independently_without_corrupting_siblings() {
    let cases = [
        (
            serde_json::json!({"schemaVersion": 1, "selectedThemeId": "unknown", "immersiveBackgroundStyle": "dark"}),
            selection(AppearanceThemeId::EchoVinyl, ImmersiveBackgroundStyle::Dark),
        ),
        (
            serde_json::json!({"schemaVersion": 1, "selectedThemeId": 7, "immersiveBackgroundStyle": "light"}),
            selection(
                AppearanceThemeId::EchoVinyl,
                ImmersiveBackgroundStyle::Light,
            ),
        ),
        (
            serde_json::json!({"schemaVersion": 1, "selectedThemeId": "echo-square", "immersiveBackgroundStyle": "blue"}),
            selection(
                AppearanceThemeId::EchoSquare,
                ImmersiveBackgroundStyle::Light,
            ),
        ),
        (
            serde_json::json!({"schemaVersion": 1, "selectedThemeId": "echo-square", "immersiveBackgroundStyle": false}),
            selection(
                AppearanceThemeId::EchoSquare,
                ImmersiveBackgroundStyle::Light,
            ),
        ),
        (
            serde_json::json!({"schemaVersion": 1, "immersiveBackgroundStyle": "dark"}),
            selection(AppearanceThemeId::EchoVinyl, ImmersiveBackgroundStyle::Dark),
        ),
        (
            serde_json::json!({"schemaVersion": 1, "selectedThemeId": "echo-square"}),
            selection(
                AppearanceThemeId::EchoSquare,
                ImmersiveBackgroundStyle::Light,
            ),
        ),
    ];

    for (appearance, expected) in cases {
        let (_dir, store) = store();
        let original = write_document(
            &store,
            &serde_json::json!({
                "appearance": appearance,
                "window": {"x": 0, "y": 0, "width": 1280, "height": 800, "maximized": false},
                "playbackSession": {"queue": [7, 8]}
            }),
        );

        let state = store.appearance_state().expect("recover invalid field");
        assert_eq!(state.selection, expected);
        assert!(state.recovery_reason.is_some());
        let legacy = store.load().expect("valid siblings");
        assert!(legacy.window.is_some());
        assert!(!legacy.had_corruption);
        assert_eq!(
            store.playback_session().expect("session"),
            Some(serde_json::json!({"queue": [7, 8]}))
        );
        assert_eq!(fs::read(&store.path).expect("original bytes"), original);
    }
}

#[test]
fn invalid_whole_documents_fall_back_without_being_rewritten() {
    for original in [b"{ invalid JSON ".as_slice(), b"[]".as_slice()] {
        let (_dir, store) = store();
        fs::write(&store.path, original).expect("seed invalid document");
        let state = store.appearance_state().expect("recover document");
        assert_eq!(state.selection, AppearanceSelection::default());
        assert!(state.recovery_reason.is_some());
        assert_eq!(fs::read(&store.path).expect("original bytes"), original);
    }
}

#[test]
fn future_appearance_is_protected_from_all_writes() {
    let (_dir, store) = store();
    let future = serde_json::json!({
        "schemaVersion": 2,
        "selectedThemeId": "future-theme",
        "immersiveBackgroundStyle": "dark",
        "futurePayload": {"opaque": [1, 2, 3]}
    });
    let original = write_document(
        &store,
        &serde_json::json!({"theme": "coral", "appearance": future, "futureDesktop": 42}),
    );

    let state = store.appearance_state().expect("recover future slot");
    assert_eq!(state.selection, AppearanceSelection::default());
    assert!(state.recovery_reason.is_some());
    assert!(matches!(
        store.set_appearance_theme(AppearanceThemeId::EchoSquare),
        Err(StateError::FutureAppearanceVersion)
    ));
    assert!(matches!(
        store.set_immersive_background_style(ImmersiveBackgroundStyle::Dark),
        Err(StateError::FutureAppearanceVersion)
    ));
    assert_eq!(fs::read(&store.path).expect("protected bytes"), original);

    store.set_theme(DesktopTheme::Cobalt).expect("legacy theme");
    store
        .set_window_state(Some(WindowState {
            x: 3,
            y: 4,
            width: 900,
            height: 700,
            maximized: false,
        }))
        .expect("window");
    store
        .set_playback_session(Some(serde_json::json!({"queue": [11]})))
        .expect("session");
    EffectsPreferencesPort::write(
        &store,
        &EffectsDocument::default(),
        PreferencesWrite::Normal,
    )
    .expect("effects");
    store
        .write_normalization(&NormalizationPreference::default())
        .expect("normalization");

    let raw = read_document(&store);
    assert_eq!(raw["appearance"], future);
    assert_eq!(raw["futureDesktop"], 42);
    assert_eq!(raw["theme"], "cobalt");
    assert_eq!(raw["window"]["width"], 900);
    assert_eq!(raw["playbackSession"]["queue"][0], 11);
    assert_eq!(raw["effects"]["schemaVersion"], 1);
    assert_eq!(raw["normalization"]["schemaVersion"], 1);
}

#[test]
fn invalid_appearance_survives_legacy_writes_and_supports_explicit_repair() {
    let (_dir, store) = store();
    let invalid = serde_json::json!({
        "schemaVersion": 1,
        "selectedThemeId": "removed-theme",
        "immersiveBackgroundStyle": "dark",
        "futureField": {"keep": true}
    });
    write_document(
        &store,
        &serde_json::json!({"theme": "coral", "appearance": invalid}),
    );
    store.set_theme(DesktopTheme::Cobalt).expect("legacy write");
    assert_eq!(read_document(&store)["appearance"], invalid);

    let repaired = store
        .set_appearance_theme(AppearanceThemeId::EchoSquare)
        .expect("explicit repair");
    assert_eq!(
        repaired,
        selection(
            AppearanceThemeId::EchoSquare,
            ImmersiveBackgroundStyle::Dark,
        )
    );
    let raw = read_document(&store);
    assert_eq!(raw["appearance"]["selectedThemeId"], "echo-square");
    assert_eq!(raw["appearance"]["immersiveBackgroundStyle"], "dark");
    assert_eq!(raw["appearance"]["futureField"], invalid["futureField"]);
    assert_eq!(
        store
            .appearance_state()
            .expect("read repaired")
            .recovery_reason,
        None
    );
}

#[test]
fn appearance_writes_preserve_every_sibling_and_unknown_field() {
    let (_dir, store) = store();
    let normalization = serde_json::to_value(NormalizationPreference {
        enabled: true,
        mode: NormalizationMode::Album,
        preamp_db: 3.0,
        ..NormalizationPreference::default()
    })
    .expect("normalization JSON");
    let effects = serde_json::json!({"schemaVersion": 99, "futurePayload": [1, 2, 3]});
    let window =
        serde_json::json!({"x": 5, "y": 6, "width": 1024, "height": 768, "maximized": true});
    let playback = serde_json::json!({"queue": [4, 5], "positionMs": 9000});
    write_document(
        &store,
        &serde_json::json!({
            "theme": "coral",
            "closeBehavior": "background",
            "window": window,
            "playbackSession": playback,
            "effects": effects,
            "normalization": normalization,
            "appearance": {
                "schemaVersion": 1,
                "selectedThemeId": "echo-vinyl",
                "immersiveBackgroundStyle": "light",
                "futureField": {"keep": true}
            },
            "futureDesktop": {"opaque": true}
        }),
    );

    store
        .set_appearance_theme(AppearanceThemeId::EchoSquare)
        .expect("theme");
    store
        .set_immersive_background_style(ImmersiveBackgroundStyle::Dark)
        .expect("background");

    let raw = read_document(&store);
    assert_eq!(raw["theme"], "coral");
    assert_eq!(raw["closeBehavior"], "background");
    assert_eq!(raw["window"], window);
    assert_eq!(raw["playbackSession"], playback);
    assert_eq!(raw["effects"], effects);
    assert_eq!(raw["normalization"], normalization);
    assert_eq!(raw["futureDesktop"], serde_json::json!({"opaque": true}));
    assert_eq!(
        raw["appearance"]["futureField"],
        serde_json::json!({"keep": true})
    );
    assert_eq!(raw["appearance"]["selectedThemeId"], "echo-square");
    assert_eq!(raw["appearance"]["immersiveBackgroundStyle"], "dark");
}

#[test]
fn legacy_and_versioned_writes_preserve_the_complete_appearance_slot() {
    let (_dir, store) = store();
    let appearance = serde_json::json!({
        "schemaVersion": 1,
        "selectedThemeId": "echo-square",
        "immersiveBackgroundStyle": "dark",
        "futureField": [1, 2, 3]
    });
    write_document(
        &store,
        &serde_json::json!({
            "appearance": appearance,
            "effects": serde_json::to_value(EffectsDocument::default()).expect("effects JSON"),
            "normalization": serde_json::to_value(NormalizationPreference::default())
                .expect("normalization JSON"),
            "futureDesktop": {"keep": "yes"}
        }),
    );

    store.set_theme(DesktopTheme::Turquoise).expect("theme");
    store
        .set_close_behavior(CloseBehavior::Background)
        .expect("close behavior");
    store
        .set_window_state(Some(WindowState {
            x: 8,
            y: 9,
            width: 1100,
            height: 750,
            maximized: false,
        }))
        .expect("window");
    store
        .set_playback_session(Some(serde_json::json!({"queue": [21, 22]})))
        .expect("session");
    EffectsPreferencesPort::write(
        &store,
        &EffectsDocument::default(),
        PreferencesWrite::Normal,
    )
    .expect("effects");
    store
        .write_normalization(&NormalizationPreference {
            enabled: true,
            preamp_db: 1.5,
            ..NormalizationPreference::default()
        })
        .expect("normalization");

    let raw = read_document(&store);
    assert_eq!(raw["appearance"], appearance);
    assert_eq!(raw["futureDesktop"], serde_json::json!({"keep": "yes"}));
    assert_eq!(raw["theme"], "turquoise");
    assert_eq!(raw["closeBehavior"], "background");
    assert_eq!(raw["window"]["width"], 1100);
    assert_eq!(raw["playbackSession"]["queue"][1], 22);
    assert_eq!(raw["normalization"]["enabled"], true);
}

#[test]
fn failed_appearance_write_keeps_the_last_confirmed_state() {
    let (_dir, store) = store();
    store
        .set_appearance_theme(AppearanceThemeId::EchoSquare)
        .expect("confirmed theme");
    let original = fs::read(&store.path).expect("confirmed bytes");
    let file_name = store
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("state file name");
    let parent = store.path.parent().expect("state parent");
    for attempt in 0..8 {
        fs::create_dir(parent.join(format!(".{file_name}.{}.{attempt}.tmp", std::process::id())))
            .expect("colliding temp directory");
    }

    assert!(
        store
            .set_immersive_background_style(ImmersiveBackgroundStyle::Dark)
            .is_err(),
        "all exclusive temporary paths are blocked"
    );
    assert_eq!(fs::read(&store.path).expect("unchanged file"), original);
    assert_eq!(
        store
            .appearance_state()
            .expect("confirmed selection")
            .selection,
        selection(
            AppearanceThemeId::EchoSquare,
            ImmersiveBackgroundStyle::Light,
        )
    );
}
