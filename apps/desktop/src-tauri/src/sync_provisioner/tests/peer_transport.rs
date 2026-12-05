//! Peer transport reuse (D33): one tokio runtime and one pinned HTTPS client
//! per stored peer identity, rebuilt whenever anything about that identity
//! changes.

use super::tests::*;
use echo_core::infrastructure::filesystem::{
    Blake3ContentHasher, RootConstrainedFileSystem, RootRegistry,
};

fn provisioner() -> (tempfile::TempDir, NativeSyncProvisioner) {
    let directory = tempfile::tempdir().unwrap();
    let runtime = echo_desktop::runtime::app::assemble(
        &directory.path().join("replica.sqlite"),
        &directory.path().join("covers"),
    )
    .unwrap();
    let database = runtime.database.clone();
    let root_path = directory.path().join("library");
    std::fs::create_dir_all(root_path.join("media")).unwrap();
    prepared_empty_library(&root_path);
    let root = derive_root_id(&root_path.canonicalize().unwrap());
    runtime.registry.register(root, &root_path);
    LibraryRepository::upsert(
        database.as_ref(),
        &LibraryRoot::new(root, root_path, true, true),
    )
    .unwrap();
    let registry = RootRegistry::new();
    registry.register(root, directory.path().join("library"));
    let publication = RemoteResourcePublishDeps {
        fs: Arc::new(RootConstrainedFileSystem::new(registry.clone())),
        hasher: Arc::new(Blake3ContentHasher::new(registry)),
        journal: database.clone(),
    };
    let provisioner = NativeSyncProvisioner::new(
        database,
        directory.path().join("private"),
        publication,
        runtime.deps,
        ScanSupervisor::new(),
    );
    (directory, provisioner)
}

fn certificate() -> Vec<u8> {
    rcgen::generate_simple_self_signed(vec!["localhost".into()])
        .unwrap()
        .cert
        .der()
        .to_vec()
}

fn identity(binding: SyncBinding, certificate_der: &[u8], token: &str) -> PeerIdentity {
    PeerIdentity {
        binding,
        local_root: LibraryRootId::new(),
        local_device: DeviceId::new(),
        host_device: DeviceId::new(),
        generation: "invitation-1".to_owned(),
        endpoint: "https://127.0.0.1:50826/".to_owned(),
        host_certificate_der: certificate_der.to_vec(),
        bearer_token: token.to_owned(),
    }
}

fn binding() -> SyncBinding {
    SyncBinding {
        library_id: LibraryId::new(),
        authority_id: AuthorityId::new(),
        epoch: Epoch::INITIAL,
    }
}

/// Wait for a retired transport's client to be released. The discard runs on a
/// detached thread, so the release is asynchronous but must converge.
fn assert_released(weak: &std::sync::Weak<LanClient>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while weak.upgrade().is_some() {
        assert!(
            Instant::now() < deadline,
            "a retired peer transport must not keep its bearer token alive"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A steady-state peer must build exactly one transport: every watch and every
/// cycle of an unchanged identity reuses the same runtime and connection pool,
/// so a caught-up peer pays no TLS handshake per round.
#[test]
fn a_steady_peer_reuses_one_transport_across_rounds() {
    let (_directory, provisioner) = provisioner();
    let certificate_der = certificate();
    let stored = identity(binding(), &certificate_der, "steady-token-0123456789");

    let first = provisioner.peer_transport(&stored).unwrap();
    for _ in 0..4 {
        let again = provisioner.peer_transport(&stored).unwrap();
        assert!(Arc::ptr_eq(&first, &again));
    }
    assert_eq!(provisioner.peer_transport_builds(), 1);
    assert!(Arc::ptr_eq(
        &first,
        &provisioner.cached_peer_transport().unwrap()
    ));
}

/// A rotated bearer token must rebuild the transport, and the superseded
/// client — the only holder of the old token — must be released rather than
/// kept for a later round.
#[test]
fn a_rotated_bearer_token_rebuilds_the_transport_and_releases_the_old_one() {
    let (_directory, provisioner) = provisioner();
    let certificate_der = certificate();
    let stored = identity(binding(), &certificate_der, "first-token-0123456789");
    let first = provisioner.peer_transport(&stored).unwrap();
    let retired_transport = Arc::downgrade(&first);
    let retired = Arc::downgrade(&first.client);
    drop(first);

    let rotated = identity(binding(), &certificate_der, "second-token-0123456789");
    let second = provisioner.peer_transport(&rotated).unwrap();

    assert!(!retired_transport.ptr_eq(&Arc::downgrade(&second)));
    assert_eq!(provisioner.peer_transport_builds(), 2);
    assert!(Arc::ptr_eq(
        &second,
        &provisioner.cached_peer_transport().unwrap()
    ));
    assert_released(&retired);
}

/// A renewed pinned certificate, a moved endpoint and a new pairing generation
/// all change what the next request must present, so none of them may reuse the
/// transport built from the superseded identity.
#[test]
fn a_renewed_certificate_endpoint_or_generation_rebuilds_the_transport() {
    let (_directory, provisioner) = provisioner();
    let certificate_der = certificate();
    let stored = identity(binding(), &certificate_der, "steady-token-0123456789");
    provisioner.peer_transport(&stored).unwrap();

    let mut renewed = stored.clone();
    renewed.host_certificate_der = certificate();
    provisioner.peer_transport(&renewed).unwrap();
    assert_eq!(provisioner.peer_transport_builds(), 2);

    let mut moved = stored.clone();
    moved.endpoint = "https://127.0.0.1:50999/".to_owned();
    provisioner.peer_transport(&moved).unwrap();
    assert_eq!(provisioner.peer_transport_builds(), 3);

    let mut repaired = stored;
    repaired.generation = "invitation-2".to_owned();
    provisioner.peer_transport(&repaired).unwrap();
    assert_eq!(provisioner.peer_transport_builds(), 4);
}

/// A client is bound to one binding. A different binding must never be served
/// by the transport that authenticated the previous one.
#[test]
fn a_transport_is_never_shared_across_bindings() {
    let (_directory, provisioner) = provisioner();
    let certificate_der = certificate();
    let first_binding = binding();
    let first = provisioner
        .peer_transport(&identity(
            first_binding,
            &certificate_der,
            "steady-token-0123456789",
        ))
        .unwrap();

    let second_binding = SyncBinding {
        library_id: LibraryId::new(),
        authority_id: AuthorityId::new(),
        epoch: Epoch::INITIAL,
    };
    assert_ne!(first_binding, second_binding);
    let second = provisioner
        .peer_transport(&identity(
            second_binding,
            &certificate_der,
            "steady-token-0123456789",
        ))
        .unwrap();

    assert!(!Arc::ptr_eq(&first, &second));
    assert_eq!(provisioner.peer_transport_builds(), 2);
}

/// Detaching the binding discards the transport immediately, so no connection
/// and no bearer token can outlive the identity that authenticated it.
#[test]
fn detaching_the_binding_discards_the_cached_transport() {
    let (_directory, provisioner) = provisioner();
    let certificate_der = certificate();
    let stored = identity(binding(), &certificate_der, "steady-token-0123456789");
    let first = provisioner.peer_transport(&stored).unwrap();
    let retired_transport = Arc::downgrade(&first);
    let retired = Arc::downgrade(&first.client);
    drop(first);

    provisioner.invalidate_peer_transport();
    assert!(provisioner.cached_peer_transport().is_none());
    assert_released(&retired);

    let rebuilt = provisioner.peer_transport(&stored).unwrap();
    assert!(!retired_transport.ptr_eq(&Arc::downgrade(&rebuilt)));
    assert_eq!(provisioner.peer_transport_builds(), 2);
}
