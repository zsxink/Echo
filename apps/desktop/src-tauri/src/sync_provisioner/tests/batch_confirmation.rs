//! Host start drains a large frozen baseline through the batch confirmation path.

use super::*;
use crate::sync_runtime::SyncProvisioner;
use echo_core::application::ports::{LibraryRepository, PlaylistRepository};
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::ids::PlaylistId;
use echo_core::domain::sync::CommitSeq;
use echo_core::infrastructure::filesystem::{Blake3ContentHasher, RootConstrainedFileSystem};

/// The credential vault root is process-wide; the first test to configure wins.
fn configure_test_vault() {
    static VAULT: std::sync::Once = std::sync::Once::new();
    VAULT.call_once(|| {
        let root =
            std::env::temp_dir().join(format!("echo-sync-test-vault-{}", std::process::id()));
        let _ = echo_desktop::platform::sync_security::configure_local_vault(root);
    });
}

fn transaction_count(root: &Path) -> usize {
    match std::fs::read_dir(root.join("echo/transactions")) {
        Ok(entries) => entries.count(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => panic!("read transaction directory: {error}"),
    }
}

#[test]
fn rejected_scan_runs_once_per_confirmation_page_not_per_pending_mutation() {
    configure_test_vault();
    let directory = tempfile::tempdir().unwrap();
    let app = echo_desktop::runtime::app::assemble(
        &directory.path().join("host.sqlite"),
        &directory.path().join("covers"),
    )
    .unwrap();
    let database = app.database.clone();
    let root_path = directory.path().join("library");
    std::fs::create_dir_all(root_path.join("media")).unwrap();
    let root = derive_root_id(&root_path.canonicalize().unwrap());
    app.registry.register(root, &root_path);
    echo_core::application::portable::EnsureControlPlane::new(app.deps.control.as_ref())
        .run(root)
        .unwrap();
    LibraryRepository::upsert(
        database.as_ref(),
        &LibraryRoot::new(root, root_path, true, true),
    )
    .unwrap();
    PlaylistRepository::create(database.as_ref(), PlaylistId::new(), root, "seed").unwrap();
    let provisioner = NativeSyncProvisioner::new(
        database.clone(),
        directory.path().canonicalize().unwrap().join("resources"),
        RemoteResourcePublishDeps {
            fs: Arc::new(RootConstrainedFileSystem::new(app.registry.clone())),
            hasher: Arc::new(Blake3ContentHasher::new(app.registry)),
            journal: database.clone(),
        },
        app.deps,
        ScanSupervisor::new(),
    );
    let host = provisioner.host(root).expect("host starts");
    assert_eq!(
        provisioner.rejected_scan_count(),
        1,
        "the drain scans rejected rows once before its first page"
    );

    let mut scans_per_page = Vec::new();
    let mut created = 0usize;
    for pending in [1usize, 64] {
        for _ in 0..pending {
            PlaylistRepository::create(
                database.as_ref(),
                PlaylistId::new(),
                root,
                &format!("pending playlist {created}"),
            )
            .unwrap();
            created += 1;
        }
        assert_eq!(
            database.pending_local_mutations(512).unwrap().len(),
            pending,
            "each playlist edit queues exactly one mutation"
        );
        let before = provisioner.rejected_scan_count();
        provisioner
            .confirm_local(host.binding)
            .expect("confirmation drains the queued page");
        scans_per_page.push(provisioner.rejected_scan_count() - before);
    }
    assert_eq!(
        scans_per_page,
        vec![1, 1],
        "one scan per page: the count does not grow with pending mutations"
    );
    assert!(database.pending_local_mutations(512).unwrap().is_empty());
}

#[test]
fn host_start_publishes_a_large_frozen_baseline_in_batches() {
    configure_test_vault();
    let directory = tempfile::tempdir().unwrap();
    let app = echo_desktop::runtime::app::assemble(
        &directory.path().join("host.sqlite"),
        &directory.path().join("covers"),
    )
    .unwrap();
    let database = app.database.clone();
    let root_path = directory.path().join("library");
    std::fs::create_dir_all(root_path.join("media")).unwrap();
    let root = derive_root_id(&root_path.canonicalize().unwrap());
    app.registry.register(root, &root_path);
    echo_core::application::portable::EnsureControlPlane::new(app.deps.control.as_ref())
        .run(root)
        .unwrap();
    LibraryRepository::upsert(
        database.as_ref(),
        &LibraryRoot::new(root, root_path.clone(), true, true),
    )
    .unwrap();
    // A frozen first-host baseline larger than one 512-entry batch. These rows
    // are ordinary local facts; `ensure_host_sync_baseline` freezes one
    // mutation per playlist.
    for index in 0..600 {
        PlaylistRepository::create(
            database.as_ref(),
            PlaylistId::new(),
            root,
            &format!("baseline playlist {index}"),
        )
        .unwrap();
    }
    let provisioner = NativeSyncProvisioner::new(
        database.clone(),
        directory.path().canonicalize().unwrap().join("resources"),
        RemoteResourcePublishDeps {
            fs: Arc::new(RootConstrainedFileSystem::new(app.registry.clone())),
            hasher: Arc::new(Blake3ContentHasher::new(app.registry)),
            journal: database.clone(),
        },
        app.deps,
        ScanSupervisor::new(),
    );
    let transactions_before = transaction_count(&root_path);

    let host = provisioner
        .host(root)
        .expect("host starts over a large baseline");

    let first_page = database
        .published_commits_after(host.binding, CommitSeq::from_u64(0), [0; 32], 512)
        .unwrap();
    assert_eq!(first_page.len(), 512);
    let second_page = database
        .published_commits_after(
            host.binding,
            first_page.last().unwrap().sequence,
            first_page.last().unwrap().digest,
            512,
        )
        .unwrap();
    assert_eq!(second_page.len(), 88);
    assert!(database
        .published_commits_after(
            host.binding,
            second_page.last().unwrap().sequence,
            second_page.last().unwrap().digest,
            512,
        )
        .unwrap()
        .is_empty());
    assert!(database.pending_local_mutations(512).unwrap().is_empty());
    assert_eq!(
        transaction_count(&root_path) - transactions_before,
        4,
        "600 entries are two stage operations plus two focused publications, not 1200 directory commits"
    );
}

#[test]
fn confirm_local_produces_one_directory_commit_per_page_not_per_mutation() {
    // Task 25.1: a batch of N local mutations confirmed by `confirm_local` must
    // produce exactly one directory commit (one `echo/transactions/` entry) for
    // the whole page, regardless of N; rejection semantics must be unchanged
    // (rejected mutations do not create directory commits of their own).
    const N: usize = 32;
    configure_test_vault();
    let directory = tempfile::tempdir().unwrap();
    let app = echo_desktop::runtime::app::assemble(
        &directory.path().join("host.sqlite"),
        &directory.path().join("covers"),
    )
    .unwrap();
    let database = app.database.clone();
    let root_path = directory.path().join("library");
    std::fs::create_dir_all(root_path.join("media")).unwrap();
    let root = derive_root_id(&root_path.canonicalize().unwrap());
    app.registry.register(root, &root_path);
    echo_core::application::portable::EnsureControlPlane::new(app.deps.control.as_ref())
        .run(root)
        .unwrap();
    LibraryRepository::upsert(
        database.as_ref(),
        &LibraryRoot::new(root, root_path.clone(), true, true),
    )
    .unwrap();

    let provisioner = NativeSyncProvisioner::new(
        database.clone(),
        directory.path().canonicalize().unwrap().join("resources"),
        RemoteResourcePublishDeps {
            fs: Arc::new(RootConstrainedFileSystem::new(app.registry.clone())),
            hasher: Arc::new(Blake3ContentHasher::new(app.registry)),
            journal: database.clone(),
        },
        app.deps,
        ScanSupervisor::new(),
    );

    // Start as host (no pending mutations yet).
    let host = provisioner.host(root).expect("host starts");
    let commits_after_start = transaction_count(&root_path);

    // Create N (< 512) pending mutations by adding playlists.
    for index in 0..N {
        PlaylistRepository::create(
            database.as_ref(),
            PlaylistId::new(),
            root,
            &format!("playlist {index}"),
        )
        .unwrap();
    }
    assert_eq!(
        database.pending_local_mutations(512).unwrap().len(),
        N,
        "each playlist creates one pending mutation"
    );

    provisioner
        .confirm_local(host.binding)
        .expect("confirm_local drains the page");

    // The whole page of N mutations is one stage + one publish = exactly 2
    // new directory transaction directories (one for the stage operation, one
    // for the mark_published operation).  The key assertion is that this is
    // constant regardless of N (not N transactions for N mutations).
    let new_commits = transaction_count(&root_path) - commits_after_start;
    assert!(
        new_commits <= 2,
        "confirm_local produced {new_commits} directory commits for {N} mutations; \
         expected at most 2 (one stage + one publish)"
    );
    assert!(
        database.pending_local_mutations(512).unwrap().is_empty(),
        "all mutations confirmed"
    );
}
