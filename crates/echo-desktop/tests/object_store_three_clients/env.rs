//! Strict isolated `RustFS` test environment and bounded cleanup.
//!
//! Credentials, endpoint, signed URLs and the credential file contents never
//! appear in output, panic messages or error formatting. Only the explicit
//! `ECHO_SYNC_*` variables are consulted; missing values fail the test.

use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_core::application::ports::object_store::StoreError;
use echo_desktop::ipc::object_store_sync::{ObjectStoreAddressingDto, ObjectStoreConfigureRequest};
use echo_object_store::{Addressing, Credentials, Endpoint, S3Client};
use std::env;
use std::time::{Duration, Instant};
use uuid::Uuid;

const REQUIRED: [&str; 7] = [
    "ECHO_SYNC_ENDPOINT",
    "ECHO_SYNC_REGION",
    "ECHO_SYNC_BUCKET",
    "ECHO_SYNC_TEST_ACCESS_KEY",
    "ECHO_SYNC_TEST_SECRET_KEY",
    "ECHO_SYNC_ADMIN_ACCESS_KEY",
    "ECHO_SYNC_ADMIN_SECRET_KEY",
];

/// Isolated test configuration. Deliberately not `Debug` and never formatted.
pub struct RustfsEnv {
    origin: String,
    region: String,
    bucket: String,
    ca_pem: Option<Vec<u8>>,
    sync_access: String,
    sync_secret: String,
    admin_access: String,
    admin_secret: String,
}

fn required(key: &str) -> String {
    env::var(key)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| panic!("explicit three-client acceptance requires {key}"))
}

impl RustfsEnv {
    pub fn load() -> Self {
        let mut missing = Vec::new();
        for key in REQUIRED {
            if env::var(key)
                .ok()
                .is_none_or(|value| value.trim().is_empty())
            {
                missing.push(key);
            }
        }
        assert!(
            missing.is_empty(),
            "explicit three-client acceptance requires environment variables: {}",
            missing.join(", ")
        );
        let origin = required("ECHO_SYNC_ENDPOINT");
        assert!(
            origin.starts_with("https://"),
            "ECHO_SYNC_ENDPOINT must be an https origin"
        );
        let bucket = required("ECHO_SYNC_BUCKET");
        assert_eq!(bucket, "echo-sync-test", "refusing non-test bucket");
        let sync_access = required("ECHO_SYNC_TEST_ACCESS_KEY");
        let sync_secret = required("ECHO_SYNC_TEST_SECRET_KEY");
        let admin_access = required("ECHO_SYNC_ADMIN_ACCESS_KEY");
        let admin_secret = required("ECHO_SYNC_ADMIN_SECRET_KEY");
        assert!(
            sync_access != admin_access,
            "separate cleanup credential required"
        );
        assert!(
            sync_secret != admin_secret,
            "separate cleanup secret required"
        );
        let ca_pem = match env::var_os("ECHO_SYNC_CA_PEM") {
            Some(path) if !path.is_empty() => {
                Some(std::fs::read(path).expect("read the test CA file named by ECHO_SYNC_CA_PEM"))
            }
            _ => None,
        };
        Self {
            origin,
            region: required("ECHO_SYNC_REGION"),
            bucket,
            ca_pem,
            sync_access,
            sync_secret,
            admin_access,
            admin_secret,
        }
    }

    /// A random prefix isolates every run inside the shared test bucket.
    pub fn prefix() -> String {
        format!("three-{}", Uuid::new_v4())
    }

    fn endpoint(&self, prefix: &str) -> Endpoint {
        Endpoint::new(
            &self.origin,
            &self.region,
            &self.bucket,
            prefix,
            Addressing::Path,
        )
        .expect("isolated test endpoint must be valid")
    }

    pub fn configure_request(&self, prefix: &str, enable: bool) -> ObjectStoreConfigureRequest {
        ObjectStoreConfigureRequest {
            origin: self.origin.clone(),
            region: self.region.clone(),
            bucket: self.bucket.clone(),
            prefix: prefix.to_owned(),
            addressing: ObjectStoreAddressingDto::Path,
            sync_access_key_id: self.sync_access.clone(),
            sync_secret_access_key: self.sync_secret.clone(),
            maintenance_access_key_id: None,
            maintenance_secret_access_key: None,
            enable: Some(enable),
        }
    }

    /// Private service CA bytes, when the isolated service uses one.
    pub fn ca_pem(&self) -> Option<&[u8]> {
        self.ca_pem.as_deref()
    }

    pub fn sync_client(&self, prefix: &str) -> S3Client {
        let credentials = Credentials::new(&self.sync_access, &self.sync_secret)
            .expect("sync test credential must be valid");
        Self::build(self.endpoint(prefix), credentials, self.ca_pem.as_deref())
    }

    pub fn admin_client(&self, prefix: &str) -> S3Client {
        let credentials = Credentials::for_cleanup(&self.admin_access, &self.admin_secret)
            .expect("cleanup test credential must be valid");
        Self::build(self.endpoint(prefix), credentials, self.ca_pem.as_deref())
    }

    fn build(endpoint: Endpoint, credentials: Credentials, ca_pem: Option<&[u8]>) -> S3Client {
        match ca_pem {
            Some(pem) => S3Client::with_ca_pem(endpoint, credentials, pem)
                .expect("build the isolated test client"),
            None => S3Client::new(endpoint, credentials).expect("build the isolated test client"),
        }
    }
}

/// Deletes only objects and multipart uploads under one random prefix using
/// the cleanup credential, then asserts the prefix is empty.
pub struct CleanupGuard {
    admin: S3Client,
    finished: bool,
    deleted_objects: usize,
    aborted_uploads: usize,
}

impl CleanupGuard {
    pub fn begin(env: &RustfsEnv, prefix: &str) -> Self {
        let admin = env.admin_client(prefix);
        let guard = Self {
            admin,
            finished: false,
            deleted_objects: 0,
            aborted_uploads: 0,
        };
        let objects = guard
            .admin
            .list_objects("")
            .expect("list objects before the test");
        let uploads = guard
            .admin
            .list_multipart_uploads("")
            .expect("list multipart uploads before the test");
        assert!(
            objects.is_empty() && uploads.is_empty(),
            "isolated prefix was not empty before the test: objects={} uploads={}",
            objects.len(),
            uploads.len()
        );
        guard
    }

    /// Remove every object and abort every upload under the prefix. Any
    /// cleanup error or residual listing fails the test.
    pub fn finish(mut self) {
        let started = Instant::now();
        let outcome = self.clean(12);
        self.finished = true;
        if let Err(message) = outcome {
            panic!("isolated prefix cleanup failed: {message}");
        }
        let objects = self
            .admin
            .list_objects("")
            .expect("list objects after cleanup");
        let uploads = self
            .admin
            .list_multipart_uploads("")
            .expect("list multipart uploads after cleanup");
        assert!(
            objects.is_empty() && uploads.is_empty(),
            "isolated prefix is not empty after cleanup: objects={} uploads={}",
            objects.len(),
            uploads.len()
        );
        println!(
            "[three-clients] cleanup: objects_deleted={} uploads_aborted={} cleanup_elapsed_ms={}",
            self.deleted_objects,
            self.aborted_uploads,
            started.elapsed().as_millis()
        );
    }

    fn clean(&mut self, attempts: usize) -> Result<(), String> {
        let mut last_counts = (0_usize, 0_usize);
        for attempt in 0..attempts {
            let uploads = self
                .admin
                .list_multipart_uploads("")
                .map_err(|error| format!("list multipart uploads: {error:?}"))?;
            for upload in uploads {
                match self
                    .admin
                    .abort_multipart_upload(&upload.key, &upload.upload_id)
                {
                    Ok(()) | Err(StoreError::Missing) => self.aborted_uploads += 1,
                    Err(error) => return Err(format!("abort multipart upload: {error:?}")),
                }
            }
            let objects = self
                .admin
                .list_objects("")
                .map_err(|error| format!("list objects: {error:?}"))?;
            for object in objects {
                match self.admin.delete_object(&object.key, &object.token) {
                    Ok(()) => self.deleted_objects += 1,
                    Err(StoreError::Missing | StoreError::Changed) => {}
                    Err(error) => return Err(format!("delete object: {error:?}")),
                }
            }
            let objects_left = self
                .admin
                .list_objects("")
                .map_err(|error| format!("list objects: {error:?}"))?;
            let uploads_left = self
                .admin
                .list_multipart_uploads("")
                .map_err(|error| format!("list multipart uploads: {error:?}"))?;
            last_counts = (objects_left.len(), uploads_left.len());
            if last_counts == (0, 0) {
                return Ok(());
            }
            if attempt + 1 < attempts {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        Err(format!(
            "residual objects={} uploads={}",
            last_counts.0, last_counts.1
        ))
    }
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        match self.clean(4) {
            Ok(()) => println!(
                "[three-clients] cleanup after unwind: objects_deleted={} uploads_aborted={}",
                self.deleted_objects, self.aborted_uploads
            ),
            Err(message) => println!("[three-clients] cleanup after unwind failed: {message}"),
        }
    }
}
