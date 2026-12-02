//! Contract test for the command names that Tauri actually registers.

use std::collections::BTreeSet;

#[test]
fn registered_tauri_commands_match_the_generated_result_map() {
    let bootstrap = include_str!("../src/bootstrap.rs");
    let (before, handler) = bootstrap
        .split_once("tauri::generate_handler![")
        .expect("Tauri bootstrap must register the desktop IPC command table");
    assert!(
        !before.contains("generate_handler!"),
        "unexpected second handler registry"
    );
    let (entries, after) = handler
        .split_once(']')
        .expect("handler command list ends with ]");
    assert!(
        !after.contains("generate_handler!"),
        "unexpected second handler registry"
    );

    let mut registered = BTreeSet::new();
    for entry in entries
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        let (_, name) = entry
            .rsplit_once("::")
            .expect("handler entries must be module-qualified commands");
        assert!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
            "unexpected Tauri command entry {entry:?}"
        );
        assert!(
            registered.insert(name),
            "duplicate registered command {name}"
        );
    }

    let generated = echo_desktop::ipc::generated_typescript();
    let (_, result_map) = generated
        .split_once("export interface IpcCommandResultMap {\n")
        .expect("IPC generator must emit its command result map");
    let (rows, _) = result_map
        .split_once("\n}")
        .expect("command result map ends with }");
    let mut declared = BTreeSet::new();
    for row in rows.lines() {
        let (name, _) = row
            .trim()
            .strip_prefix("readonly ")
            .and_then(|entry| entry.split_once(':'))
            .expect("IPC result map entries must have a name and return type");
        assert!(declared.insert(name), "duplicate generated command {name}");
    }

    let missing_types: Vec<_> = registered.difference(&declared).collect();
    let unregistered: Vec<_> = declared.difference(&registered).collect();
    assert!(
        missing_types.is_empty() && unregistered.is_empty(),
        "registered commands missing generated types: {missing_types:?}; generated types with no registered command: {unregistered:?}"
    );
}
