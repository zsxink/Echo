//! Architecture guard for LAN adapters: dependencies point inward to Core.

use std::fs;
use std::path::Path;

#[test]
fn sync_adapter_depends_on_core_without_leaking_transport_into_core() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let sync_manifest = fs::read_to_string(workspace.join("crates/echo-sync/Cargo.toml"))
        .expect("read echo-sync manifest");
    let core_manifest = fs::read_to_string(workspace.join("crates/echo-core/Cargo.toml"))
        .expect("read echo-core manifest");

    assert!(sync_manifest.contains("echo-core = { path = \"../echo-core\" }"));
    assert!(transport_dependencies(&core_manifest).is_empty());
}

const TRANSPORT: &[&str] = &[
    "echo-sync",
    "echo-object-store",
    "aws-sdk-s3",
    "aws-sigv4",
    "rust-s3",
    "axum",
    "reqwest",
    "rustls",
    "tokio",
    "mdns-sd",
    "hyper",
    "hyper-util",
    "hmac",
    "sha2",
    "ring",
    "http",
    "ureq",
];

fn transport_dependencies(manifest: &str) -> Vec<String> {
    fn visit(table: &toml::Table, found: &mut Vec<String>) {
        for (section, value) in table {
            let Some(items) = value.as_table() else {
                continue;
            };
            if section == "dependencies" || section.ends_with("-dependencies") {
                for (name, spec) in items {
                    let package = spec
                        .get("package")
                        .and_then(toml::Value::as_str)
                        .unwrap_or(name);
                    if TRANSPORT.contains(&package) {
                        found.push(package.to_owned());
                    }
                }
            } else {
                visit(items, found);
            }
        }
    }
    let mut found = Vec::new();
    visit(&toml::from_str(manifest).unwrap(), &mut found);
    found
}

#[test]
fn catches_aliased_and_target_specific_transports_but_ignores_comments() {
    for name in TRANSPORT {
        let manifest = format!(
            r#"[target.'cfg(unix)'.dependencies]
alias = {{ package = "{name}", version = "1" }}"#
        );
        assert_eq!(transport_dependencies(&manifest), [*name]);
    }
    assert!(transport_dependencies("[dependencies]\nserde = '1' # reqwest").is_empty());
}
