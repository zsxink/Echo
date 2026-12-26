//! Dedicated test credentials only. Never fall back to ambient S3 profiles.
#![allow(dead_code)]
use echo_object_store::{Addressing, Credentials, Endpoint, S3Client};
use std::env;
use uuid::Uuid;

fn required(key: &str) -> String {
    env::var(key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| panic!("explicit RustFS test requires {key}"))
}

/// Explicitly exported isolated test configuration. Secrets stay inside this
/// type and are never formatted or logged.
pub struct TestEnvironment {
    origin: String,
    region: String,
    bucket: String,
    writer_access: String,
    writer_secret: String,
    admin_access: String,
    admin_secret: String,
    ca_pem: Option<Vec<u8>>,
}

impl TestEnvironment {
    pub fn load() -> Self {
        let bucket = required("ECHO_SYNC_BUCKET");
        assert!(bucket == "echo-sync-test", "refusing non-test bucket");
        let writer_access = required("ECHO_SYNC_TEST_ACCESS_KEY");
        let admin_access = required("ECHO_SYNC_ADMIN_ACCESS_KEY");
        assert!(
            writer_access != admin_access,
            "separate cleanup credential required"
        );
        let ca_pem =
            env::var_os("ECHO_SYNC_CA_PEM").map(|path| std::fs::read(path).expect("read test CA"));
        Self {
            origin: required("ECHO_SYNC_ENDPOINT"),
            region: required("ECHO_SYNC_REGION"),
            bucket,
            writer_access,
            writer_secret: required("ECHO_SYNC_TEST_SECRET_KEY"),
            admin_access,
            admin_secret: required("ECHO_SYNC_ADMIN_SECRET_KEY"),
            ca_pem,
        }
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn ca_pem(&self) -> Option<&[u8]> {
        self.ca_pem.as_deref()
    }

    pub fn build_client(
        &self,
        origin: &str,
        prefix: &str,
        ca_pem: Option<&[u8]>,
        cleanup: bool,
    ) -> S3Client {
        let endpoint =
            Endpoint::new(origin, &self.region, &self.bucket, prefix, Addressing::Path).unwrap();
        let credentials = if cleanup {
            Credentials::for_cleanup(&self.admin_access, &self.admin_secret).unwrap()
        } else {
            Credentials::new(&self.writer_access, &self.writer_secret).unwrap()
        };
        match ca_pem {
            Some(pem) => S3Client::with_ca_pem(endpoint, credentials, pem).unwrap(),
            None => S3Client::new(endpoint, credentials).unwrap(),
        }
    }

    pub fn clients(&self, prefix: &str) -> (S3Client, S3Client) {
        (
            self.build_client(&self.origin, prefix, self.ca_pem.as_deref(), false),
            self.build_client(&self.origin, prefix, self.ca_pem.as_deref(), true),
        )
    }
}

pub fn clients() -> (S3Client, S3Client) {
    TestEnvironment::load().clients(&format!("contract-{}", Uuid::new_v4()))
}
