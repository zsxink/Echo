//! Replica recovery, upload idempotence, and held-watch outcomes for native
//! merge cycles.

#[allow(clippy::wildcard_imports)]
use super::tests::*;

#[tokio::test]
async fn confirmed_remote_tombstone_supersedes_local_delete_intent() {
    let fixture = LanMergeFixture::new().await;
    let operation = echo_core::domain::ids::OperationId::new();
    echo_core::application::delete::intent::begin(
        &fixture.provisioner.scan_deps,
        fixture.root,
        operation,
        ObjectKey::Song(fixture.host_song),
        1_000,
    )
    .expect("persist local undo intent");

    let origin = DeviceId::from_uuid(fixture.replica.current_device_id().as_uuid());
    let deletion = MutationCandidate {
        resource_refs: Vec::new(),
        mutation_id: MutationId::new(),
        origin_device_id: origin,
        origin_seq: 1,
        previous_mutation_id: None,
        object: ObjectKey::Song(fixture.host_song),
        base_object_version: None,
        payload: serde_json::json!({"tombstone": true}),
    };
    let staged = fixture
        .host
        .stage_confirmation(fixture.peer.binding, &deletion)
        .expect("host accepts final deletion");
    fixture
        .host
        .mark_published(staged.checkpoint.expect("published tombstone"))
        .expect("publish final deletion");

    let queue = ScopedLocalQueue {
        database: fixture.replica.as_ref(),
        root: fixture.root,
    };
    fixture
        .provisioner
        .pull_host_changes(&fixture.client, &fixture.peer, &fixture.endpoint, &queue)
        .await
        .expect("apply authenticated tombstone page");

    let replay = fixture
        .provisioner
        .scan_deps
        .control
        .durability()
        .unwrap()
        .recover(fixture.root)
        .unwrap();
    let state = replay
        .states()
        .filter(|state| {
            state.kind == echo_core::domain::library::durability::StateKind::DeleteIntent
                && state.id == operation.as_uuid()
        })
        .last()
        .expect("local intent remains durably recorded");
    let intent: echo_core::domain::sync::LocalDeleteIntent =
        serde_json::from_value(state.payload.clone()).unwrap();
    assert_eq!(
        intent.state,
        echo_core::domain::sync::DeleteIntentState::SupersededByRemoteTombstone
    );
}

/// A resource is prepared once per session. The unacked mutation keeps
/// declaring it every cycle, so without the session cache a 512-deep backlog
/// re-sends `prepare` for the whole queue each round and re-reads each blob
/// twice to re-derive BLAKE3.
#[tokio::test]
async fn native_upload_prepares_a_resource_once_until_the_host_acks_it() {
    use echo_core::domain::entities::Song;
    use echo_core::domain::ids::{RelativeMediaPath, Revision, SongId};
    let fixture = LanMergeFixture::new().await;
    let song = Song::new(
        SongId::new(),
        fixture.root,
        RelativeMediaPath::new("media/upload.flac").unwrap(),
        Revision::INITIAL,
    );
    let bytes = b"uploadable audio bytes";
    let mut song = song;
    song.apply_scan_facts(
        blake3::hash(bytes).to_hex().to_string(),
        bytes.len() as u64,
        1,
        echo_core::domain::media::AudioFormat::Flac,
    );
    SongRepository::upsert(fixture.replica.as_ref(), &song).unwrap();
    std::fs::write(
        fixture.directory.path().join("peer/media/upload.flac"),
        bytes,
    )
    .unwrap();
    fixture
        .replica
        .ensure_replica_sync_baseline(fixture.peer.binding, fixture.root)
        .unwrap();
    let device = DeviceId::from_uuid(fixture.replica.current_device_id().as_uuid());
    for manifest in fixture
        .replica
        .local_sync_resource_manifests(fixture.root)
        .unwrap()
    {
        fixture
            .resources
            .import_reader(
                device,
                &PrepareResource {
                    binding: fixture.peer.binding,
                    resource: ResourceRefDto::from(&manifest),
                },
                &mut std::io::Cursor::new(bytes),
            )
            .unwrap();
    }
    let pending = fixture.replica.pending_local_mutations(512).unwrap();
    assert!(!pending.is_empty());
    assert!(pending
        .iter()
        .flat_map(|mutation| &mutation.resource_refs)
        .any(|resource| resource.kind == SharedResourceKind::Audio));
    // The baseline enqueues one mutation per local projection, so several of
    // them re-declare the same audio resource. Each distinct resource is
    // prepared exactly once.
    let distinct: std::collections::HashSet<_> = pending
        .iter()
        .flat_map(|mutation| &mutation.resource_refs)
        .map(|resource| resource.digest.to_hex())
        .collect();
    assert!(!distinct.is_empty());

    fixture
        .provisioner
        .upload_pending_resources(
            &fixture.client,
            &fixture.peer,
            &fixture.endpoint,
            fixture.root,
        )
        .await
        .unwrap();
    assert_eq!(
        fixture.host_prepares.load(Ordering::Relaxed),
        distinct.len()
    );

    // The host has not acknowledged the mutation, so the next cycle selects the
    // same resource again; it must not cost another request or another hash.
    fixture
        .provisioner
        .upload_pending_resources(
            &fixture.client,
            &fixture.peer,
            &fixture.endpoint,
            fixture.root,
        )
        .await
        .unwrap();
    assert_eq!(fixture.host_prepares.load(Ordering::Relaxed), 1);
}

/// Pull until the replica sits at the host's head, so the next commit page is
/// empty and the host holds it open for the watch under test.
async fn pull_replica_to_host_head(fixture: &LanMergeFixture) {
    let queue = ScopedLocalQueue {
        database: fixture.replica.as_ref(),
        root: fixture.root,
    };
    fixture
        .provisioner
        .pull_host_changes(&fixture.client, &fixture.peer, &fixture.endpoint, &queue)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_host_publication_ends_a_held_watch() {
    use echo_core::domain::ids::SongId;
    let fixture = LanMergeFixture::new().await;
    pull_replica_to_host_head(&fixture).await;

    let cancelled = Arc::new(AtomicBool::new(false));
    // Records when the host's publication committed, so the assertion below
    // measures propagation latency rather than the test's own settle delay.
    let published_at = Arc::new(Mutex::new(None::<Instant>));
    let joined = tokio::time::timeout(Duration::from_secs(10), async {
        let published_at = Arc::clone(&published_at);
        tokio::join!(
            async {
                // Let the watch settle into the held page before publishing.
                tokio::time::sleep(Duration::from_millis(300)).await;
                let committed = Instant::now();
                publish_test_song(
                    &fixture.host,
                    fixture.peer.binding,
                    SongId::new(),
                    2,
                    Some(fixture.host_mutation),
                    vec![],
                );
                *published_at
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(committed);
            },
            fixture.provisioner.watch_peer_commits(
                &fixture.client,
                &fixture.peer,
                fixture.root,
                cancelled,
                Duration::from_secs(30),
            ),
        )
    })
    .await;
    let ((), outcome) = joined.expect("a held watch must end when the host publishes");
    assert_eq!(outcome.unwrap(), WatchOutcome::Advanced);
    // The host rechecks the held page every 500 ms, so the peer learns about a
    // publication in about one second — the plain-poll floor is ten. The bound
    // stays well under that floor while tolerating a contended two-core runner,
    // where a recheck can slip past two seconds (observed 2.53 s on Windows CI).
    let latency = published_at
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .expect("the publication committed")
        .elapsed();
    assert!(
        latency < Duration::from_secs(4),
        "the held watch took {latency:?} to notice the publication"
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One end-to-end re-bootstrap cycle with local work.
async fn a_reclaimed_anchor_rebootstraps_the_replica_and_preserves_local_work() {
    use echo_core::application::playlist::durable::DurableLibraryEdits;

    let fixture = LanMergeFixture::build(false, true).await;
    // The first cycle enrolls the replica at the host's initial head.
    fixture
        .provisioner
        .merge_peer_library(
            &fixture.client,
            &fixture.peer,
            &fixture.endpoint,
            &fixture.resources,
            fixture.root,
        )
        .await
        .unwrap();
    let queue = ScopedLocalQueue {
        database: fixture.replica.as_ref(),
        root: fixture.root,
    };
    let old = queue
        .replica_checkpoint(fixture.peer.host_device_id)
        .unwrap();
    assert_eq!(old.sequence.as_u64(), 1);

    // The host publishes two more commits.
    let second_song = echo_core::domain::ids::SongId::new();
    let (_, second_mutation) = publish_test_song(
        &fixture.host,
        fixture.peer.binding,
        second_song,
        2,
        Some(fixture.host_mutation),
        Vec::new(),
    );
    let third_song = echo_core::domain::ids::SongId::new();
    let (third, _) = publish_test_song(
        &fixture.host,
        fixture.peer.binding,
        third_song,
        3,
        Some(second_mutation),
        Vec::new(),
    );

    // The peer reported H=3 before its local database was restored from an
    // older copy still parked at sequence 1. The host can now prove that the
    // old anchor belongs to a reclaimed published prefix.
    fixture
        .client
        .report_applied_checkpoint(&fixture.endpoint, third)
        .await
        .unwrap();
    fixture.host.set_host_log_truncation(true).unwrap();
    assert_eq!(
        fixture
            .host
            .truncate_host_log(fixture.peer.binding)
            .unwrap(),
        Some(third)
    );
    assert_eq!(
        queue
            .replica_checkpoint(fixture.peer.host_device_id)
            .unwrap(),
        old
    );

    // A local edit queued after the restored checkpoint must survive the
    // re-bootstrap and still reach the host.
    let playlist = {
        let deps = &fixture.provisioner.scan_deps;
        let edits = DurableLibraryEdits {
            control: deps.control.as_ref(),
            songs: deps.songs.as_ref(),
            playlists: deps.playlists.as_ref(),
            unit: deps.uow.as_ref(),
            device: deps.device_id.current_device_id(),
        };
        edits
            .create_playlist(fixture.root, "survives rebootstrap")
            .unwrap()
    };

    // A watch must classify the reclaimed anchor as work, not as a transport
    // failure; the next catch-up cycle performs the durable re-bootstrap.
    let outcome = tokio::time::timeout(
        Duration::from_secs(10),
        fixture.provisioner.watch_peer_commits(
            &fixture.client,
            &fixture.peer,
            fixture.root,
            Arc::new(AtomicBool::new(false)),
            Duration::from_secs(30),
        ),
    )
    .await
    .expect("a reclaimed anchor must end the watch")
    .unwrap();
    assert_eq!(outcome, WatchOutcome::Advanced);
    assert_eq!(
        queue
            .replica_checkpoint(fixture.peer.host_device_id)
            .unwrap(),
        old,
        "watching must not advance the durable checkpoint"
    );

    fixture
        .provisioner
        .merge_peer_library(
            &fixture.client,
            &fixture.peer,
            &fixture.endpoint,
            &fixture.resources,
            fixture.root,
        )
        .await
        .expect("the peer re-bootstraps from a fresh snapshot");

    let checkpoint = queue
        .replica_checkpoint(fixture.peer.host_device_id)
        .unwrap();
    // The preserved local playlist is pushed during the same merge, so the
    // replica finishes at the host head (the reclaimed snapshot checkpoints,
    // then the newly accepted local edit), never stuck on the old anchor.
    assert!(checkpoint.sequence.as_u64() >= third.sequence.as_u64());
    assert_eq!(
        checkpoint,
        fixture
            .host
            .latest_published_sync_checkpoint(fixture.peer.binding)
            .unwrap()
    );
    assert!(!fixture
        .replica
        .replica_rebootstrap_pending(fixture.peer.host_device_id, fixture.peer.binding)
        .unwrap());
    assert!(fixture
        .replica
        .replica_enrollment_complete(fixture.peer.host_device_id)
        .unwrap());
    for song in [fixture.host_song, second_song, third_song] {
        assert!(
            SongRepository::by_id(fixture.replica.as_ref(), song)
                .unwrap()
                .is_some(),
            "snapshot re-bootstrap must restore {song:?}"
        );
    }
    assert_eq!(
        echo_core::application::ports::PlaylistRepository::name(fixture.host.as_ref(), playlist)
            .unwrap()
            .as_deref(),
        Some("survives rebootstrap"),
        "the queued local edit must survive the snapshot and push afterwards"
    );
}

#[tokio::test]
async fn a_local_write_ends_a_held_watch() {
    use echo_core::application::ports::PlaylistRepository;
    use echo_core::domain::ids::PlaylistId;
    let fixture = LanMergeFixture::new().await;
    pull_replica_to_host_head(&fixture).await;

    let cancelled = Arc::new(AtomicBool::new(false));
    let joined = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                // A local write wakes every sync listener, including the
                // channel this provisioner registered for its watch.
                PlaylistRepository::create(
                    fixture.replica.as_ref(),
                    PlaylistId::new(),
                    fixture.root,
                    "Local edit",
                )
                .unwrap();
            },
            fixture.provisioner.watch_peer_commits(
                &fixture.client,
                &fixture.peer,
                fixture.root,
                cancelled,
                Duration::from_secs(30),
            ),
        )
    })
    .await;
    let ((), outcome) = joined.expect("a held watch must end on a local write");
    assert_eq!(outcome.unwrap(), WatchOutcome::LocalWrite);
}

/// The notifier only wakes the waiter; the counter decides whether work is
/// pending. A permit with nothing behind it must never end a held watch as a
/// local write, and a write that lands before the watch starts must still be
/// consumed by the pre-check without holding the connection.
#[tokio::test]
async fn a_wake_permit_without_pending_work_never_reports_a_local_write() {
    use echo_core::application::ports::PlaylistRepository;
    use echo_core::domain::ids::PlaylistId;
    let fixture = LanMergeFixture::new().await;
    pull_replica_to_host_head(&fixture).await;

    // A permit with no local write behind it.
    let notify = fixture.provisioner.local_wake_notify();
    notify.notify_one();
    assert!(
        !fixture.provisioner.take_local_wake(),
        "a notifier permit must not be mistaken for pending local work"
    );

    // A write committed before the watch starts is consumed by the pre-check.
    PlaylistRepository::create(
        fixture.replica.as_ref(),
        PlaylistId::new(),
        fixture.root,
        "Local edit",
    )
    .unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        fixture.provisioner.watch_peer_commits(
            &fixture.client,
            &fixture.peer,
            fixture.root,
            cancelled,
            Duration::from_secs(30),
        ),
    )
    .await
    .expect("a pending local write must end the watch at once");
    assert_eq!(outcome.unwrap(), WatchOutcome::LocalWrite);
    assert!(
        !fixture.provisioner.take_local_wake(),
        "the consumed wake-up must not be reported twice"
    );
}

/// The page a held watch receives is the next cycle's first catch-up page: it
/// must be applied, not thrown away and fetched again.
#[tokio::test]
async fn a_watched_page_is_applied_by_the_next_cycle_instead_of_being_refetched() {
    use echo_core::domain::ids::SongId;
    let fixture = LanMergeFixture::new().await;
    pull_replica_to_host_head(&fixture).await;
    publish_test_song(
        &fixture.host,
        fixture.peer.binding,
        SongId::new(),
        2,
        Some(fixture.host_mutation),
        vec![],
    );

    let cancelled = Arc::new(AtomicBool::new(false));
    let outcome = tokio::time::timeout(
        Duration::from_secs(10),
        fixture.provisioner.watch_peer_commits(
            &fixture.client,
            &fixture.peer,
            fixture.root,
            cancelled,
            Duration::from_secs(30),
        ),
    )
    .await
    .expect("the publication ends the held watch");
    assert_eq!(outcome.unwrap(), WatchOutcome::Advanced);

    let queue = ScopedLocalQueue {
        database: fixture.replica.as_ref(),
        root: fixture.root,
    };
    let pulls_before = fixture.host_pulls.load(Ordering::Relaxed);
    fixture
        .provisioner
        .pull_host_changes(&fixture.client, &fixture.peer, &fixture.endpoint, &queue)
        .await
        .unwrap();
    assert_eq!(
        fixture.host_pulls.load(Ordering::Relaxed) - pulls_before,
        0,
        "the next cycle must apply the watched page instead of fetching it again"
    );

    // The page is consumed, so a later cycle fetches normally.
    let pulls_after = fixture.host_pulls.load(Ordering::Relaxed);
    fixture
        .provisioner
        .pull_host_changes(&fixture.client, &fixture.peer, &fixture.endpoint, &queue)
        .await
        .unwrap();
    assert!(
        fixture.host_pulls.load(Ordering::Relaxed) > pulls_after,
        "a cycle with no watched page must still ask the host"
    );
}
