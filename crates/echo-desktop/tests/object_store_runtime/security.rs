#![allow(clippy::wildcard_imports)]
use super::support::*;
use echo_desktop::runtime::object_store::{
    CredentialScope, EventOutcome, IgnoreReason, ObjectStoreEvent, ObjectStorePhase, RoundOutcome,
    WaitOutcome,
};
use std::path::Path;
use std::time::Duration;

fn file_contains(path: &Path, needle: &[u8]) -> bool {
    std::fs::read(path)
        .is_ok_and(|bytes| bytes.windows(needle.len()).any(|window| window == needle))
}

fn directory_contains(root: &Path, needle: &[u8]) -> bool {
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if directory_contains(&path, needle) {
                return true;
            }
        } else if file_contains(&path, needle) {
            return true;
        }
    }
    false
}

#[test]
#[allow(clippy::too_many_lines)] // One end-to-end redaction and credential-scope contract.
fn credentials_are_reference_only_redacted_and_scope_separated() {
    let f = RuntimeFixture::new();
    let config = f.runtime.vault().load_config(f.root).unwrap().unwrap();
    assert_eq!(config.sync_credential.as_str(), "sync-cred");
    assert_eq!(
        config.maintenance_credential.as_ref().unwrap().as_str(),
        "maintenance-cred"
    );
    let sync = f
        .runtime
        .vault()
        .load_credential(&config.sync_credential)
        .unwrap();
    assert_eq!(sync.scope(), CredentialScope::Sync);
    assert!(!sync.permits_cleanup());
    let maintenance = f
        .runtime
        .vault()
        .load_maintenance_credential(&config)
        .unwrap();
    assert_eq!(maintenance.scope(), CredentialScope::Maintenance);
    assert!(maintenance.permits_cleanup());

    let sync_debug = format!("{sync:?}");
    assert!(!sync_debug.contains(SYNC_SECRET));
    assert!(!sync_debug.contains(SYNC_ACCESS));
    assert!(sync_debug.contains("[REDACTED]"));
    let maintenance_debug = format!("{maintenance:?}");
    assert!(!maintenance_debug.contains(MAINT_SECRET));
    assert!(!maintenance_debug.contains(MAINT_ACCESS));

    let snapshot = f.vault_store.snapshot();
    let config_handle = format!("object-store-config-{}", f.root.as_uuid());
    let config_bytes = snapshot
        .iter()
        .find(|(handle, _)| handle == &config_handle)
        .map(|(_, bytes)| bytes)
        .expect("config must be in the secure store");
    let config_text = String::from_utf8_lossy(config_bytes);
    assert!(config_text.contains("sync-cred"));
    assert!(!config_text.contains(SYNC_SECRET));
    assert!(!config_text.contains(SYNC_ACCESS));
    assert!(!config_text.contains(MAINT_SECRET));
    assert!(!config_text.contains(MAINT_ACCESS));
    let install_handle = format!(
        "object-store-install-{}-{}",
        f.root.as_uuid(),
        f.local.as_uuid()
    );
    let installation = snapshot
        .iter()
        .find(|(handle, _)| handle == &install_handle)
        .map(|(_, bytes)| bytes)
        .expect("installation identity must be in the secure store");
    assert_eq!(installation.len(), 16);

    let db = f.dir.path().join("echo.sqlite");
    for secret in [SYNC_SECRET, SYNC_ACCESS, MAINT_SECRET, MAINT_ACCESS] {
        assert!(!file_contains(&db, secret.as_bytes()));
        assert!(!directory_contains(&f.library_path, secret.as_bytes()));
    }
    let config_debug = format!("{config:?}");
    assert!(!config_debug.contains(SYNC_SECRET));
    assert!(!config_debug.contains(SYNC_ACCESS));
    for status in f.observers.lock().unwrap().iter() {
        let debug = format!("{status:?}");
        assert!(!debug.contains(SYNC_SECRET));
        assert!(!debug.contains(SYNC_ACCESS));
        assert!(!debug.contains(MAINT_SECRET));
    }
    assert!(!format!("{:?}", f.runtime.status()).contains(SYNC_SECRET));

    let summary = f.sync_and_wait(ObjectStoreEvent::ForegroundResumed);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.transport.last_scope(), Some(CredentialScope::Sync));
    assert_eq!(f.transport.last_access().as_deref(), Some(SYNC_ACCESS));

    // The maintenance secret is independent and never needed by a normal round.
    f.runtime
        .vault()
        .delete_secret(config.maintenance_credential.as_ref().unwrap())
        .unwrap();
    f.save_plays(1);
    assert_eq!(
        f.saved_play_event(1),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    let summary = f.sync_and_wait(ObjectStoreEvent::ManualSync);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(1));
    assert_eq!(f.transport.last_scope(), Some(CredentialScope::Sync));

    // A maintenance-scoped value stored under the sync handle is refused
    // before any transport connection is opened.
    let wrong_scope = echo_desktop::runtime::object_store::ObjectStoreCredential::new(
        "wrong-access",
        "wrong-secret",
        CredentialScope::Maintenance,
    )
    .unwrap();
    f.runtime
        .vault()
        .save_credential(&config.sync_credential, &wrong_scope)
        .unwrap();
    let connects = f.transport.connects();
    let summary = f.sync_and_wait(ObjectStoreEvent::ManualSync);
    assert_eq!(summary.outcome, RoundOutcome::AuthorizationRequired);
    assert_eq!(f.transport.connects(), connects);
    assert!(f.runtime.status().credential_required);
    assert_eq!(
        f.runtime.status().phase,
        ObjectStorePhase::AuthorizationRequired
    );
}

#[test]
fn revoked_credentials_stop_automatic_retry_and_keep_pending_work() {
    let f = RuntimeFixture::new();
    f.save_plays(1);
    assert_eq!(
        f.saved_play_event(1),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    f.store.set_deny(true);
    let summary = f.sync_and_wait(ObjectStoreEvent::ManualSync);
    assert_eq!(summary.outcome, RoundOutcome::AuthorizationRequired);
    assert!(f.runtime.status().credential_required);
    assert_eq!(
        f.runtime.status().phase,
        ObjectStorePhase::AuthorizationRequired
    );
    assert_eq!(f.transport.connects(), 1);

    f.save_plays(1);
    assert_eq!(
        f.saved_play_event(1),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    assert_eq!(f.runtime.status().saved_plays, 2);
    for event in [
        ObjectStoreEvent::ManualSync,
        ObjectStoreEvent::ForegroundResumed,
        ObjectStoreEvent::OtherSyncTask,
        ObjectStoreEvent::Background,
    ] {
        assert_eq!(
            f.runtime.notify(event),
            EventOutcome::Ignored(IgnoreReason::CredentialRequired),
            "event {event:?} must not retry revoked credentials"
        );
    }
    assert_eq!(f.transport.connects(), 1);
    assert_eq!(f.store.publications(), 0);

    f.store.set_deny(false);
    assert!(matches!(
        f.runtime.retry_after_credentials_changed(),
        EventOutcome::Started(_)
    ));
    let WaitOutcome::Completed(summary) = f.runtime.wait(Duration::from_secs(5)) else {
        panic!("retry did not complete");
    };
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(2));
    assert_eq!(f.transport.connects(), 2);
    assert!(!f.runtime.status().credential_required);
    assert_eq!(f.runtime.status().saved_plays, 0);
    assert_eq!(f.runtime.status().phase, ObjectStorePhase::Idle);
}

#[test]
fn disabled_and_unconfigured_libraries_have_zero_network_side_effects() {
    let unconfigured = RuntimeFixture::new_unconfigured();
    assert_eq!(
        unconfigured.runtime.status().phase,
        ObjectStorePhase::Unconfigured
    );
    for event in [
        ObjectStoreEvent::ForegroundResumed,
        ObjectStoreEvent::NetworkRestored,
        ObjectStoreEvent::ManualSync,
        ObjectStoreEvent::BusinessUpdate,
        ObjectStoreEvent::SavedEdit,
        ObjectStoreEvent::OtherSyncTask,
        ObjectStoreEvent::Background,
        ObjectStoreEvent::Enabled,
        ObjectStoreEvent::Exit,
    ] {
        let outcome = unconfigured.runtime.notify(event);
        assert!(
            matches!(outcome, EventOutcome::Ignored(_)),
            "unconfigured {event:?} -> {outcome:?}"
        );
    }
    assert_eq!(unconfigured.transport.connects(), 0);
    assert_eq!(unconfigured.store.head_reads(), 0);
    assert_eq!(unconfigured.store.publications(), 0);
    assert!(unconfigured
        .object_store_facts(unconfigured.root)
        .is_empty());

    let disabled = RuntimeFixture::new_disabled();
    disabled.save_plays(1);
    let facts_before = disabled.object_store_facts(disabled.root);
    for event in [
        ObjectStoreEvent::SavedPlays(4),
        ObjectStoreEvent::ManualSync,
        ObjectStoreEvent::ForegroundResumed,
        ObjectStoreEvent::NetworkRestored,
        ObjectStoreEvent::BusinessUpdate,
        ObjectStoreEvent::OtherSyncTask,
        ObjectStoreEvent::Background,
        ObjectStoreEvent::Exit,
    ] {
        let outcome = disabled.runtime.notify(event);
        assert_eq!(
            outcome,
            EventOutcome::Ignored(IgnoreReason::Disabled),
            "disabled {event:?} -> {outcome:?}"
        );
    }
    assert_eq!(disabled.transport.connects(), 0);
    assert_eq!(disabled.store.head_reads(), 0);
    assert_eq!(disabled.store.publications(), 0);
    assert_eq!(disabled.object_store_facts(disabled.root), facts_before);
    assert_eq!(disabled.runtime.status().phase, ObjectStorePhase::Disabled);
}
