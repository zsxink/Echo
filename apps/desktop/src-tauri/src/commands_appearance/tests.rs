use std::{
    fs,
    sync::{Arc, Mutex},
};

use echo_desktop::platform::local_state::PlatformCloseDefault;
use tauri::{Listener, Manager};

use super::*;

type PublishedSelection = (AppearanceSelection, AppearanceSelection);

struct Fixture {
    _dir: tempfile::TempDir,
    app: tauri::App<tauri::test::MockRuntime>,
    store: Arc<DesktopStateStore>,
    published: Arc<Mutex<Vec<PublishedSelection>>>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("create appearance test directory");
        let store = Arc::new(DesktopStateStore::new(
            dir.path().join("desktop-state.json"),
            PlatformCloseDefault::Other,
        ));
        let app = tauri::test::mock_app();
        app.manage(Arc::clone(&store));

        let published = Arc::new(Mutex::new(Vec::new()));
        let listener_store = Arc::clone(&store);
        let listener_published = Arc::clone(&published);
        app.listen(events::APPEARANCE_CHANGED_EVENT, move |event| {
            let payload = AppearanceSelection::from(
                serde_json::from_str::<StoredAppearanceSelection>(event.payload())
                    .expect("decode appearance event"),
            );
            let persisted = AppearanceSelection::from(
                listener_store
                    .appearance_state()
                    .expect("read state at event publication")
                    .selection,
            );
            listener_published
                .lock()
                .expect("appearance event list lock")
                .push((payload, persisted));
        });

        Self {
            _dir: dir,
            app,
            store,
            published,
        }
    }

    fn published(&self) -> Vec<PublishedSelection> {
        self.published
            .lock()
            .expect("appearance event list lock")
            .clone()
    }

    fn set_theme_id(&self, theme_id: &str) -> Result<AppearanceSelection, IpcErrorDto> {
        set_appearance_theme(
            self.app.handle().clone(),
            self.app.state(),
            theme_id.to_owned(),
        )
    }

    fn set_style(&self, style: &str) -> Result<AppearanceSelection, IpcErrorDto> {
        set_immersive_background_style(
            self.app.handle().clone(),
            self.app.state(),
            style.to_owned(),
        )
    }

    fn get(&self) -> Result<AppearanceSelection, IpcErrorDto> {
        get_appearance_state(self.app.state())
    }

    fn bytes(&self) -> Vec<u8> {
        fs::read(self.store.path()).expect("read appearance test document")
    }
}

fn selection(theme_id: &str, style: &str) -> AppearanceSelection {
    AppearanceSelection {
        selected_theme_id: parse_theme(theme_id).expect("valid test theme"),
        immersive_background_style: parse_background_style(style).expect("valid test style"),
        recovery_reason: None,
    }
}

#[test]
fn valid_commands_return_authoritative_state_and_publish_once_after_commit() {
    let fixture = Fixture::new();
    let mut expected_events = 0;

    for theme_id in ["echo-vinyl", "echo-square"] {
        let returned = fixture.set_theme_id(theme_id).expect("commit valid theme");
        assert_eq!(returned, selection(theme_id, "light"));
        expected_events += 1;
        let published = fixture.published();
        assert_eq!(published.len(), expected_events);
        assert_eq!(published.last(), Some(&(returned.clone(), returned)));
    }

    for style in ["light", "dark"] {
        let returned = fixture.set_style(style).expect("commit valid background");
        assert_eq!(returned, selection("echo-square", style));
        expected_events += 1;
        let published = fixture.published();
        assert_eq!(published.len(), expected_events);
        assert_eq!(published.last(), Some(&(returned.clone(), returned)));
    }
}

#[test]
fn getter_recovers_invalid_content_without_writing_or_publishing() {
    let fixture = Fixture::new();
    let original = serde_json::to_vec(&serde_json::json!({
        "appearance": {
            "schemaVersion": 1,
            "selectedThemeId": "removed-theme",
            "immersiveBackgroundStyle": "dark"
        },
        "futureDesktop": {"preserved": true}
    }))
    .expect("serialize invalid appearance seed");
    fs::write(fixture.store.path(), &original).expect("seed invalid appearance");

    let restored = fixture.get().expect("recover invalid appearance");
    assert_eq!(restored.selected_theme_id, AppearanceThemeId::EchoVinyl);
    assert_eq!(
        restored.immersive_background_style,
        ImmersiveBackgroundStyle::Dark
    );
    assert_eq!(
        restored.recovery_reason.as_deref(),
        Some("invalid appearance selectedThemeId")
    );
    assert_eq!(fixture.bytes(), original);
    assert!(fixture.published().is_empty());
}

#[test]
fn invalid_command_values_are_rejected_before_write_or_publication() {
    let fixture = Fixture::new();
    let original = serde_json::to_vec(&serde_json::json!({
        "appearance": {
            "schemaVersion": 1,
            "selectedThemeId": "echo-square",
            "immersiveBackgroundStyle": "dark"
        }
    }))
    .expect("serialize valid appearance seed");
    fs::write(fixture.store.path(), &original).expect("seed valid appearance");

    let invalid_theme = fixture
        .set_theme_id("removed-theme")
        .expect_err("unknown theme must fail");
    assert_eq!(invalid_theme.code, "validation");
    assert_eq!(invalid_theme.message_key, "appearance.invalidTheme");
    assert_eq!(invalid_theme.field.as_deref(), Some("themeId"));

    let invalid_style = fixture
        .set_style("blue")
        .expect_err("unknown background must fail");
    assert_eq!(invalid_style.code, "validation");
    assert_eq!(
        invalid_style.message_key,
        "appearance.invalidBackgroundStyle"
    );
    assert_eq!(invalid_style.field.as_deref(), Some("style"));

    assert_eq!(fixture.bytes(), original);
    assert!(fixture.published().is_empty());
}

#[test]
fn future_version_reads_safely_and_rejects_both_writes_without_publication() {
    let fixture = Fixture::new();
    let original = serde_json::to_vec(&serde_json::json!({
        "appearance": {
            "schemaVersion": 2,
            "selectedThemeId": "future-theme",
            "immersiveBackgroundStyle": "dark",
            "futurePayload": [1, 2, 3]
        }
    }))
    .expect("serialize future appearance seed");
    fs::write(fixture.store.path(), &original).expect("seed future appearance");

    let restored = fixture.get().expect("read future appearance safely");
    assert_eq!(restored.selected_theme_id, AppearanceThemeId::EchoVinyl);
    assert_eq!(
        restored.immersive_background_style,
        ImmersiveBackgroundStyle::Light
    );
    assert_eq!(
        restored.recovery_reason.as_deref(),
        Some("future appearance schema version")
    );
    assert!(fixture.published().is_empty());

    for error in [
        fixture
            .set_theme_id("echo-square")
            .expect_err("future theme"),
        fixture.set_style("dark").expect_err("future background"),
    ] {
        assert_eq!(error.code, "conflict");
        assert_eq!(error.message_key, "appearance.futureSchemaVersion");
        assert!(!error.retryable);
    }
    assert_eq!(fixture.bytes(), original);
    assert!(fixture.published().is_empty());
}

#[test]
fn failed_write_keeps_last_committed_state_and_does_not_publish() {
    let fixture = Fixture::new();
    let original = serde_json::to_vec(&serde_json::json!({
        "appearance": {
            "schemaVersion": 1,
            "selectedThemeId": "echo-square",
            "immersiveBackgroundStyle": "light"
        }
    }))
    .expect("serialize confirmed appearance");
    fs::write(fixture.store.path(), &original).expect("seed confirmed appearance");

    let file_name = fixture
        .store
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .expect("desktop-state file name");
    let parent = fixture.store.path().parent().expect("desktop-state parent");
    for attempt in 0..8 {
        fs::create_dir(parent.join(format!(".{file_name}.{}.{attempt}.tmp", std::process::id())))
            .expect("block exclusive temporary path");
    }

    let error = fixture
        .set_style("dark")
        .expect_err("blocked atomic write must fail");
    assert_eq!(error.code, "io");
    assert_eq!(error.message_key, "appearance.unsaved");
    assert!(error.retryable);
    assert_eq!(fixture.bytes(), original);
    assert!(fixture.published().is_empty());
}

#[test]
fn read_failure_returns_an_error_without_publishing() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.store.path()).expect("make desktop-state path unreadable as a file");

    let error = fixture.get().expect_err("directory read must fail");
    assert_eq!(error.code, "io");
    assert_eq!(error.message_key, "appearance.unavailable");
    assert!(error.retryable);
    assert!(fixture.published().is_empty());
}
