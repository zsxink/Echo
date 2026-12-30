//! Architecture tests for `echo-core`.
//!
//! Reusable lexical detectors live in Core's dev-only support so desktop and
//! Tauri guards enforce complementary boundaries with the same mechanics.

use std::{fs, path::Path};

#[path = "../src/domain/arch_test_support.rs"]
mod arch_test_support;

use arch_test_support::{
    all_core_source_violations, collect_rust_files, crate_use_violations, deduplicate,
    is_exempt_source, layer_of, layering_violations, manifest_violations, platform_cfg_violations,
    unsafe_violations, workspace_members,
};

fn manifest_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")
}

fn source_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

#[test]
fn rejects_forbidden_manifest_dep() {
    assert!(!manifest_violations("[dependencies]\ntauri = \"2\"\nmpv = \"0.9\"\n").is_empty());
    assert!(manifest_violations("[workspace.dependencies]\nserde = \"1\"\n").is_empty());
}

#[test]
fn rejects_forbidden_crate_use_including_inline_qualified_path() {
    assert!(!crate_use_violations("use tauri::Manager;\n").is_empty());
    assert!(!crate_use_violations("fn f() { let _ = libmpv::Client; }\n").is_empty());
    assert!(crate_use_violations("use serde::{Deserialize, Serialize};\n").is_empty());
}

#[test]
fn rejects_upward_layer_edges_including_inline_qualified_path() {
    assert!(
        !layering_violations("domain", "use crate::infrastructure::sqlite::Repo;\n").is_empty()
    );
    assert!(
        !layering_violations("domain", "fn f() { crate::application::ports::X::go(); }\n")
            .is_empty()
    );
    assert!(!layering_violations(
        "application",
        "fn f() { crate::infrastructure::X::go(); }\n"
    )
    .is_empty());
    assert!(layering_violations("domain", "use crate::domain::ids::SongId;\n").is_empty());
}

#[test]
fn rejects_platform_cfg_branch() {
    assert!(!platform_cfg_violations("#[cfg(target_os = \"windows\")]\nfn f() {}\n").is_empty());
    assert!(platform_cfg_violations("fn f() -> u8 { 1 }\n").is_empty());
}

#[test]
fn rejects_unsafe_in_production() {
    assert!(!unsafe_violations("unsafe { foo(); }\n").is_empty());
}

#[test]
fn echo_core_complies_with_architecture() {
    let manifest = fs::read_to_string(manifest_path()).expect("core manifest");
    assert!(
        manifest_violations(&manifest).is_empty(),
        "forbidden core manifest dependency"
    );

    let files = collect_rust_files(&source_root());
    assert!(!files.is_empty(), "expected Core sources");
    let mut violations = Vec::new();
    for (relative, source) in files {
        if is_exempt_source(&relative) || relative == Path::new("domain/arch_test_support.rs") {
            continue;
        }
        let mut source_violations =
            all_core_source_violations(&source, layer_of(&relative), is_exempt_source(&relative));
        // Filesystem adapters must use narrow OS-specific durability calls
        // (for example, syncing directories is supported differently on
        // Windows). Keep that platform branching below the application ports.
        if relative.starts_with(Path::new("infrastructure/filesystem")) {
            source_violations
                .retain(|violation| !violation.contains("platform cfg business branch"));
        }
        violations.extend(
            source_violations
                .into_iter()
                .map(|violation| format!("{}: {violation}", relative.display())),
        );
    }
    let violations = deduplicate(violations);
    assert!(
        violations.is_empty(),
        "architecture violations:\n{violations:#?}"
    );
}

#[test]
fn library_durability_ports_do_not_grow_the_legacy_control_surface() {
    let source = include_str!("../src/application/ports/system.rs");
    let body = source
        .split("pub trait ControlPlanePort:")
        .nth(1)
        .unwrap()
        .split("// ---------------------------------------------------------------------------")
        .next()
        .unwrap();
    assert!(
        body.matches("fn ").count() <= 15,
        "legacy baseline is 15 methods"
    );
    assert!(body.contains("fn durability("));
    for duplicate in [
        "commit_library_batch",
        "recover_library_batches",
        "library_operation_status",
        "write_library_asset",
        "read_library_asset",
    ] {
        assert!(
            !body.contains(duplicate),
            "duplicate forwarding method: {duplicate}"
        );
    }
    let projection = include_str!("../src/application/ports/library_projection.rs");
    assert!(projection.contains("pub trait LibraryProjectionPort"));
    assert!(projection.matches("fn ").count() <= 6);
    let history = include_str!("../src/application/ports/library_history.rs");
    assert!(
        !history.contains("fn project_library_commits"),
        "rescue must not own projection writes"
    );
}

#[test]
fn every_workspace_crate_has_an_executable_arch_guard() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let missing: Vec<_> = workspace_members(&workspace)
        .into_iter()
        .filter_map(|member| {
            let guard = member.join("tests/arch.rs");
            match fs::read_to_string(&guard) {
                Ok(source) if source.contains("#[test]") => None,
                _ => Some(guard),
            }
        })
        .collect();
    assert!(
        missing.is_empty(),
        "workspace crates without executable architecture guards: {missing:#?}"
    );
}

/// Production code of maintenance domain modules must stay free of filesystem IO.
fn domain_maintenance_fs_violations(source: &str) -> Vec<String> {
    // Production code precedes the trailing `#[cfg(test)]` module in these files.
    let production = source.split("#[cfg(test)]").next().unwrap_or(source);
    production
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
        .filter(|(_, line)| line.contains("std::fs") || line.contains("use std::fs"))
        .map(|(index, line)| format!("line {}: {}", index + 1, line.trim()))
        .collect()
}

#[test]
fn domain_maintenance_sources_do_not_reference_std_fs() {
    let root = source_root();
    let mut violations = Vec::new();
    for (relative, source) in collect_rust_files(&root) {
        let cleanup = relative.starts_with(Path::new("domain/object_store/cleanup"));
        let diagnostics = relative.starts_with(Path::new("domain/object_store/diagnostics"));
        if !cleanup && !diagnostics {
            continue;
        }
        let production = source.split("#[cfg(test)]").next().unwrap_or(&source);
        let violations_here = domain_maintenance_fs_violations(production);
        if !violations_here.is_empty() {
            violations.push(format!(
                "{}: {}",
                relative.display(),
                violations_here.join("; ")
            ));
        }
    }
    assert!(
        violations.is_empty(),
        "domain maintenance sources reference std::fs:\n{violations:#?}"
    );
}

#[test]
fn domain_maintenance_fs_guard_rejects_injected_fs_calls() {
    for sample in [
        "use std::fs;\npub fn planner() {}",
        "pub fn planner() { let _ = std::fs::remove_file(\"x\"); }",
    ] {
        let violations = domain_maintenance_fs_violations(sample);
        assert!(
            !violations.is_empty(),
            "injected filesystem call must be rejected: {sample}"
        );
    }
    assert!(domain_maintenance_fs_violations(
        "pub fn plan(items: &[Removal]) -> Plan { Plan { items: items.to_vec() } }"
    )
    .is_empty());
    assert!(domain_maintenance_fs_violations(
        "pub fn plan() {}\n#[cfg(test)]\nmod tests { fn setup() { std::fs::write(\"x\", 1); } }"
    )
    .is_empty());
}

#[test]
fn maintenance_application_and_domain_layers_obey_dependency_direction() {
    let root = source_root();
    let application = fs::read_to_string(root.join("application/maintenance.rs")).unwrap();
    let application = application
        .split("#[cfg(test)]")
        .next()
        .unwrap_or(&application);
    assert!(!application.contains("crate::infrastructure"));
    assert!(!application.contains("std::fs::remove_file"));
    let domain_removal =
        fs::read_to_string(root.join("domain/library/durability/removal.rs")).unwrap();
    for forbidden in ["crate::infrastructure", "crate::application", "std::fs"] {
        assert!(
            !domain_removal.contains(forbidden),
            "domain removal protocol references {forbidden}"
        );
    }
    let domain_fold = fs::read_to_string(root.join("domain/library/durability/fold.rs")).unwrap();
    assert!(!domain_fold.contains("crate::infrastructure"));
    assert!(!domain_fold.contains("crate::application"));
}

fn workspace_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn all_source_files(root: &Path) -> Vec<(std::path::PathBuf, String)> {
    let mut result = Vec::new();
    if !root.exists() {
        return result;
    }
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("read source directory") {
            let entry = entry.expect("source entry");
            let path = entry.path();
            if path.is_dir() {
                if path
                    .file_name()
                    .is_some_and(|name| name == "node_modules" || name == "dist")
                {
                    continue;
                }
                pending.push(path);
            } else if path.is_file() {
                let source = fs::read_to_string(&path).unwrap_or_default();
                result.push((path, source));
            }
        }
    }
    result
}

#[test]
fn obsolete_maintenance_and_diagnostics_sources_and_exports_are_removed() {
    let root = source_root();
    assert!(!root
        .join("domain/object_store/cleanup/checkpoints.rs")
        .exists());
    assert!(!root
        .join("domain/object_store/diagnostics/health_check.rs")
        .exists());
    let cleanup = fs::read_to_string(root.join("domain/object_store/cleanup/mod.rs")).unwrap();
    let diagnostics =
        fs::read_to_string(root.join("domain/object_store/diagnostics/mod.rs")).unwrap();
    let filesystem = fs::read_to_string(root.join("infrastructure/filesystem/mod.rs")).unwrap();
    for symbol in [
        "CheckpointManager",
        "RecordsOptimizer",
        "RedundantFavorite",
        "RecordsOptimizationPlan",
        "PlaylistItemTimestampRepair",
        "TimestampRepairPlan",
        "TimestampRepairResult",
        "TombstoneCleaner",
        "TombstoneCleanupPlan",
        "PendingCleaner",
        "PendingCleanupPlan",
        "HealthChecker",
        "HealthReport",
        "FormatIssue",
        "StorageAnalysisReport",
        "StorageAnalyzer",
        "StorageUsage",
    ] {
        assert!(
            !cleanup.contains(symbol)
                && !diagnostics.contains(symbol)
                && !filesystem.contains(symbol),
            "obsolete symbol remains in module exports: {symbol}"
        );
    }
    let forbidden = [
        "CheckpointManager",
        "ChunkFile",
        "CheckpointScanResult",
        "CheckpointCleanupPlan",
        "RecordsOptimizer",
        "RedundantFavorite",
        "RecordsOptimizationPlan",
        "PlaylistItemTimestampRepair",
        "TimestampRepairPlan",
        "TimestampRepairResult",
        "infer_added_at",
        "write_document_atomically",
        "TombstoneCleaner",
        "TombstoneCleanupPlan",
        "PendingCleaner",
        "PendingCleanupPlan",
        "HealthChecker",
        "HealthReport",
        "FormatIssue",
        "StorageAnalysisReport",
        "StorageAnalyzer",
        "StorageUsage",
    ];
    for (path, source) in collect_rust_files(&root) {
        if is_exempt_source(&path) {
            continue;
        }
        for symbol in forbidden {
            assert!(
                !source.contains(symbol),
                "obsolete symbol {symbol} remains referenced in {}",
                path.display()
            );
        }
    }
}

#[test]
fn maintenance_diagnostics_ipc_symbols_are_absent_from_workspace_sources() {
    let workspace = workspace_root();
    for deleted in [
        "apps/desktop/src-tauri/src/maintenance_diagnostics_commands.rs",
        "crates/echo-desktop/src/ipc/maintenance_diagnostics.rs",
        "crates/echo-desktop/src/runtime/services/maintenance_diagnostics.rs",
        "crates/echo-desktop/src/runtime/services/tests/maintenance_diagnostics.rs",
    ] {
        assert!(
            !workspace.join(deleted).exists(),
            "deleted IPC source still exists: {deleted}"
        );
    }
    for directory in [
        "apps/desktop/src-tauri/src",
        "apps/desktop/src",
        "apps/desktop/e2e",
        "crates/echo-desktop/src",
    ] {
        for (path, source) in all_source_files(&workspace.join(directory)) {
            assert!(
                !source.contains("maintenance_diagnostics")
                    && !source.contains("MaintenanceDiagnosticsDto"),
                "dead maintenance IPC symbol remains in {}",
                path.display()
            );
        }
    }
}

#[test]
fn scale_allowlist_files_and_trait_method_limits_hold_for_maintenance() {
    let workspace = workspace_root();
    let allowlist: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(workspace.join("scripts/verify/scale-allowlist.json")).unwrap(),
    )
    .unwrap();
    assert!(
        allowlist["files"].as_array().is_some_and(Vec::is_empty),
        "root source files must not be allowlisted"
    );
    let allowlisted_traits: Vec<&str> = allowlist["traits"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    for forbidden in [
        "crates/echo-core/src/application/ports/maintenance.rs::MaintenanceCleanupPort",
        "crates/echo-core/src/application/ports/durability.rs::LibraryDurabilityPort",
    ] {
        assert!(!allowlisted_traits.contains(&forbidden));
    }
    let maintenance =
        fs::read_to_string(workspace.join("crates/echo-core/src/application/ports/maintenance.rs"))
            .unwrap();
    let body = maintenance
        .split("pub trait MaintenanceCleanupPort")
        .nth(1)
        .unwrap();
    assert!(body.matches("fn ").count() <= 6);
    for relative in [
        "crates/echo-core/src/application/maintenance.rs",
        "crates/echo-core/src/domain/library/durability.rs",
        "crates/echo-core/src/domain/library/durability/removal.rs",
        "crates/echo-core/src/domain/library/durability/fold.rs",
        "crates/echo-core/src/infrastructure/filesystem/durability.rs",
        "crates/echo-core/src/infrastructure/filesystem/control_plane.rs",
        "crates/echo-core/examples/repair_maintenance_index/tool.rs",
    ] {
        let lines = fs::read_to_string(workspace.join(relative))
            .unwrap_or_default()
            .lines()
            .count();
        assert!(lines <= 1000, "{relative} has {lines} lines");
    }
    let tool_lines = fs::read_to_string(
        workspace.join("crates/echo-core/examples/repair_maintenance_index/tool.rs"),
    )
    .unwrap()
    .lines()
    .count();
    assert!(tool_lines <= 900, "repair tool has {tool_lines} lines");
}
