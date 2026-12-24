//! The S3 transport depends only inward. Check aliases and target-specific
//! dependencies in addition to the default Cargo dependency table.
use std::collections::BTreeSet;
use toml::Table;

fn packages(manifest: &str) -> BTreeSet<String> {
    fn collect(table: &Table, result: &mut BTreeSet<String>) {
        for (name, value) in table {
            let Some(child) = value.as_table() else {
                continue;
            };
            if name == "dependencies" || name.ends_with("-dependencies") {
                for (alias, spec) in child {
                    let package = spec
                        .get("package")
                        .and_then(toml::Value::as_str)
                        .unwrap_or(alias);
                    result.insert(package.to_owned());
                }
            } else {
                collect(child, result);
            }
        }
    }
    let mut result = BTreeSet::new();
    collect(&toml::from_str(manifest).unwrap(), &mut result);
    result
}

#[test]
fn transport_implements_core_ports_and_has_no_lan_or_platform_edges() {
    use echo_core::application::ports::object_store::{ContentStore, VersionStore};
    fn implements_port<T: VersionStore + ContentStore>() {}
    implements_port::<echo_object_store::S3Client>();
    let adapter = packages(include_str!("../Cargo.toml"));
    assert!(adapter.contains("echo-core"));
    for forbidden in ["echo-sync", "echo-desktop", "echo-app", "tauri", "mdns-sd"] {
        assert!(
            !adapter.contains(forbidden),
            "adapter depends on {forbidden}"
        );
    }
    let core = packages(include_str!("../../echo-core/Cargo.toml"));
    assert!(!core.contains("echo-object-store"));
    assert!(packages(
        "[target.'cfg(unix)'.dependencies]\nlan = { package = 'echo-sync', version = '1' }"
    )
    .contains("echo-sync"));
}
