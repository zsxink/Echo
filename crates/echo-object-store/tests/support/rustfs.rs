//! Dedicated test credentials only. Never fall back to ambient S3 profiles.
use echo_object_store::{Addressing, Credentials, Endpoint, S3Client};
use std::env;
use uuid::Uuid;

fn required(key: &str) -> String {
    env::var(key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| panic!("explicit RustFS test requires {key}"))
}

pub fn clients() -> (S3Client, S3Client) {
    let bucket = required("ECHO_SYNC_BUCKET");
    assert!(bucket == "echo-sync-test", "refusing non-test bucket");
    let endpoint = Endpoint::new(
        &required("ECHO_SYNC_ENDPOINT"),
        &required("ECHO_SYNC_REGION"),
        &bucket,
        &format!("contract-{}", Uuid::new_v4()),
        Addressing::Path,
    )
    .unwrap();
    let writer = required("ECHO_SYNC_TEST_ACCESS_KEY");
    let admin = required("ECHO_SYNC_ADMIN_ACCESS_KEY");
    assert!(writer != admin, "separate cleanup credential required");
    let build = |credentials| match env::var_os("ECHO_SYNC_CA_PEM") {
        Some(path) => S3Client::with_ca_pem(
            endpoint.clone(),
            credentials,
            &std::fs::read(path).expect("read test CA"),
        )
        .unwrap(),
        None => S3Client::new(endpoint.clone(), credentials).unwrap(),
    };
    (
        build(Credentials::new(&writer, &required("ECHO_SYNC_TEST_SECRET_KEY")).unwrap()),
        build(Credentials::for_cleanup(&admin, &required("ECHO_SYNC_ADMIN_SECRET_KEY")).unwrap()),
    )
}
