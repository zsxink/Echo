//! A failed pause intent write must describe the stopped listener truthfully.

use super::*;
use echo_core::application::ports::PublicationCheckpointPort;
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::sync::{AuthorityId, CommitCheckpoint, Epoch, LibraryId};
use echo_sync::server::tls13_server_config;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

struct TestCheckpoint;

impl PublicationCheckpointPort for TestCheckpoint {
    fn advance(&self, _: CommitCheckpoint) -> Result<(), echo_core::error::Error> {
        Ok(())
    }
}

struct TestHost {
    database: Arc<SqliteDatabase>,
    binding: SyncBinding,
}

impl SyncProvisioner for TestHost {
    fn host(&self, root: LibraryRootId) -> Result<ProvisionedHost, SyncRuntimeError> {
        self.database
            .bind_sync_library(self.binding, true, root)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        let certificate = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let certificate_der = certificate.cert.der().to_vec();
        let tls = tls13_server_config(
            vec![CertificateDer::from(certificate_der.clone())],
            PrivatePkcs8KeyDer::from(certificate.key_pair.serialize_der()).into(),
        )
        .unwrap();
        Ok(ProvisionedHost {
            binding: self.binding,
            api: HostApiState::new(
                self.binding,
                Vec::new(),
                self.database.clone(),
                Arc::new(TestCheckpoint),
            )
            .unwrap(),
            tls,
            certificate_der,
            advertisement_name: format!("Echo-pause-{}", root.as_uuid()),
            device_id: self.database.current_device_id().as_uuid().to_string(),
        })
    }

    fn peer(&self, _: LibraryRootId) -> Result<ProvisionedPeer, SyncRuntimeError> {
        Err(SyncRuntimeError::Unconfigured)
    }

    fn revoke_device(&self, _: &str) -> Result<(), SyncRuntimeError> {
        Ok(())
    }

    fn leave_sync(&self, _: LibraryRootId) -> Result<(), SyncRuntimeError> {
        Ok(())
    }

    fn complete_peer_pairing(
        &self,
        _: LibraryRootId,
        _: &PairingHostDescriptor,
        _: &str,
        _: &PairingGrantDto,
    ) -> Result<(), SyncRuntimeError> {
        Err(SyncRuntimeError::Unconfigured)
    }
}

impl SyncCyclePort for TestHost {
    fn sync_now(&self, _: SyncRole) -> Result<bool, SyncRuntimeError> {
        Ok(false)
    }
}

#[test]
fn failed_paused_intent_reports_failure_and_retry_resume_restores_listener() {
    let directory = tempfile::tempdir().unwrap();
    let database = Arc::new(SqliteDatabase::open(directory.path().join("echo.sqlite")).unwrap());
    let root = LibraryRootId::new();
    database
        .upsert(&LibraryRoot::new(
            root,
            directory.path().join("library"),
            true,
            true,
        ))
        .unwrap();
    let host = Arc::new(TestHost {
        database: Arc::clone(&database),
        binding: SyncBinding {
            library_id: LibraryId::new(),
            authority_id: AuthorityId::new(),
            epoch: Epoch::INITIAL,
        },
    });
    let runtime = SyncRuntime::new(Arc::clone(&database), Some(host.clone()), Some(host));
    // The private startup primitive permits loopback without selecting a real LAN interface.
    let address: IpAddr = "127.0.0.1".parse().unwrap();
    runtime.start_host_locked(address).unwrap();
    assert!(std::net::TcpStream::connect((address, SYNC_PORT)).is_ok());
    let connection = rusqlite::Connection::open(database.path()).unwrap();
    connection.execute_batch(
        "CREATE TRIGGER reject_paused_intent BEFORE UPDATE OF session_intent ON sync_binding WHEN NEW.session_intent='paused' BEGIN SELECT RAISE(ABORT, 'intent write rejected'); END;",
    ).unwrap();
    let (statuses, events) = mpsc::channel();
    runtime.set_status_notifier(Arc::new(move |status| statuses.send(status).unwrap()));
    assert_eq!(
        runtime.pause().unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    let failed = runtime.status();
    assert_eq!(failed.state, SyncState::Failed);
    assert_eq!(
        failed.last_error.as_deref(),
        Some(SyncRuntimeError::LibraryUnavailable.message_key())
    );
    assert!(
        failed.enabled,
        "a failed pause keeps its retryable session identity"
    );
    assert!(runtime.inner.lock().unwrap().host.is_none());
    assert!(runtime.inner.lock().unwrap().sync_loop.is_none());
    assert!(
        TcpListener::bind((address, SYNC_PORT)).is_ok(),
        "the failed intent follows actual listener teardown"
    );
    assert_eq!(
        database
            .current_sync_configuration()
            .unwrap()
            .unwrap()
            .session_intent,
        SyncSessionIntent::Enabled
    );
    loop {
        let status = events.recv_timeout(Duration::from_secs(2)).unwrap();
        if status.state == SyncState::Failed {
            assert_eq!(status.last_error, failed.last_error);
            break;
        }
    }
    assert_eq!(runtime.resume().unwrap_err(), SyncRuntimeError::Busy);
    connection
        .execute_batch("DROP TRIGGER reject_paused_intent;")
        .unwrap();
    assert_eq!(runtime.pause().unwrap().state, SyncState::Paused);
    assert_eq!(
        database
            .current_sync_configuration()
            .unwrap()
            .unwrap()
            .session_intent,
        SyncSessionIntent::Paused
    );
    assert!(runtime.resume().unwrap().enabled);
    assert!(runtime.inner.lock().unwrap().host.is_some());
    assert!(
        std::net::TcpStream::connect((address, SYNC_PORT)).is_ok(),
        "resume must restore a real listening socket"
    );
    assert_eq!(
        database
            .current_sync_configuration()
            .unwrap()
            .unwrap()
            .session_intent,
        SyncSessionIntent::Enabled
    );
    runtime.stop().unwrap();
}
