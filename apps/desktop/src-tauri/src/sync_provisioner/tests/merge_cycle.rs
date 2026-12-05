//! Native first/incremental merge cycles: pull-before-upload, local
//! preservation, page draining, upload preparation idempotence and held-watch
//! outcomes.

#[allow(clippy::wildcard_imports)]
use super::tests::*;

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn native_merge_pulls_host_before_uploading_and_preserves_local_song() {
    use echo_core::domain::entities::Song;
    use echo_core::domain::ids::{RelativeMediaPath, Revision, SongId};
    let fixture = LanMergeFixture::new().await;
    let local_song = SongId::new();
    let mut song = Song::new(
        local_song,
        fixture.root,
        RelativeMediaPath::new("media/local.flac").unwrap(),
        Revision::INITIAL,
    );
    let bytes = b"keep local audio";
    song.apply_scan_facts(
        blake3::hash(bytes).to_hex().to_string(),
        bytes.len() as u64,
        1,
        echo_core::domain::media::AudioFormat::Flac,
    );
    SongRepository::upsert(fixture.replica.as_ref(), &song).unwrap();
    let sentinel = fixture.directory.path().join("peer/media/local.flac");
    std::fs::write(&sentinel, b"keep local audio").unwrap();

    fixture
        .replica
        .ensure_replica_sync_baseline(fixture.peer.binding, fixture.root)
        .unwrap();
    for manifest in fixture
        .replica
        .local_sync_resource_manifests(fixture.root)
        .unwrap()
    {
        fixture
            .resources
            .import_reader(
                DeviceId::from_uuid(fixture.replica.current_device_id().as_uuid()),
                &PrepareResource {
                    binding: fixture.peer.binding,
                    resource: ResourceRefDto::from(&manifest),
                },
                &mut std::io::Cursor::new(bytes),
            )
            .unwrap();
    }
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

    assert!(fixture.checkpoint.observed.load(Ordering::Relaxed));
    assert_eq!(
        fixture.host_pulls.load(Ordering::Relaxed),
        2,
        "the host reports the final page, so a successful push needs no closing probe"
    );
    for (database, root) in [
        (&fixture.host, fixture.host_root),
        (&fixture.replica, fixture.root),
    ] {
        let ids = database
            .all_in_root(root)
            .unwrap()
            .iter()
            .map(echo_core::domain::entities::Song::id)
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(
            ids,
            std::collections::HashSet::from([fixture.host_song, local_song])
        );
    }
    assert!(fixture
        .replica
        .pending_local_mutations(512)
        .unwrap()
        .is_empty());
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep local audio");
    let host_resources = FileResourceStore::new(
        fixture
            .directory
            .path()
            .canonicalize()
            .unwrap()
            .join("host-resources"),
    )
    .unwrap();
    assert_eq!(
        host_resources
            .download(
                fixture.peer.binding,
                blake3::hash(bytes).to_hex().as_ref(),
                0,
                bytes.len()
            )
            .unwrap()
            .bytes,
        bytes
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
        .unwrap();
    assert_eq!(
        fixture.host.all_in_root(fixture.host_root).unwrap().len(),
        2
    );
    assert_eq!(std::fs::read(sentinel).unwrap(), b"keep local audio");
}

#[tokio::test]
async fn a_song_added_during_upload_waits_for_its_own_resource_batch() {
    use echo_core::domain::entities::Song;
    use echo_core::domain::ids::{RelativeMediaPath, Revision, SongId};

    let fixture = LanMergeFixture::new().await;
    fixture
        .provisioner
        .enroll_peer_snapshot(&fixture.client, &fixture.peer, &fixture.endpoint)
        .await
        .unwrap();

    let save = |database: &SqliteDatabase, root, path: &Path, id, filename: &str| {
        let relative = format!("media/{filename}.flac");
        let bytes = filename.as_bytes();
        std::fs::write(path.join(&relative), bytes).unwrap();
        let mut song = Song::new(
            id,
            root,
            RelativeMediaPath::new(&relative).unwrap(),
            Revision::INITIAL,
        );
        song.apply_scan_facts(
            blake3::hash(bytes).to_hex().to_string(),
            bytes.len() as u64,
            1,
            echo_core::domain::media::AudioFormat::Flac,
        );
        let manifest = SharedResourceManifest::new(
            SharedResourceKind::Audio,
            echo_core::domain::sync::ResourceDigest::from_bytes(*blake3::hash(bytes).as_bytes()),
            bytes.len() as u64,
            "audio/flac".into(),
            &relative,
        )
        .unwrap();
        database
            .set_local_sync_resources(ObjectKey::Song(id), vec![manifest])
            .unwrap();
        SongRepository::upsert(database, &song).unwrap();
    };
    let root = fixture.root;
    let path = fixture.directory.path().join("peer");
    let first = SongId::new();
    save(&fixture.replica, root, &path, first, "first");
    let second = SongId::new();
    let replica = Arc::clone(&fixture.replica);
    *fixture.host_prepare_hook.lock().unwrap() = Some(Box::new(move || {
        save(&replica, root, &path, second, "second");
    }));

    fixture
        .provisioner
        .merge_peer_library(
            &fixture.client,
            &fixture.peer,
            &fixture.endpoint,
            &fixture.resources,
            root,
        )
        .await
        .unwrap();

    assert!(
        fixture.host_prepare_hook.lock().unwrap().is_none(),
        "upload hook must run"
    );
    for song in [first, second] {
        assert!(SongRepository::by_id(fixture.host.as_ref(), song)
            .unwrap()
            .is_some());
    }
    assert!(fixture
        .replica
        .pending_local_mutations(64)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn library_durability_replica_cycle_sends_original_saved_playlist() {
    use echo_core::application::playlist::durable::DurableLibraryEdits;
    use echo_core::application::ports::PlaylistRepository;
    let fixture = LanMergeFixture::new().await;
    fixture
        .provisioner
        .enroll_peer_snapshot(&fixture.client, &fixture.peer, &fixture.endpoint)
        .await
        .unwrap();
    let deps = &fixture.provisioner.scan_deps;
    let edits = DurableLibraryEdits {
        control: deps.control.as_ref(),
        songs: deps.songs.as_ref(),
        playlists: deps.playlists.as_ref(),
        unit: deps.uow.as_ref(),
        device: deps.device_id.current_device_id(),
    };
    let playlist = edits
        .create_playlist(fixture.root, "saved replica playlist")
        .unwrap();
    let second = edits
        .create_playlist(fixture.root, "second saved replica playlist")
        .unwrap();
    let replay = deps
        .control
        .durability()
        .unwrap()
        .recover(fixture.root)
        .unwrap();
    let frozen: Vec<echo_core::domain::library::durability::FrozenMutation> = replay
        .states()
        .filter(|state| {
            matches!(
                state.key.as_ref().map(|key| &key.target),
                Some(echo_core::domain::library::durability::StateTarget::Mutation { .. })
            )
        })
        .map(|state| serde_json::from_value(state.payload["frozen"].clone()).unwrap())
        .collect();
    assert_eq!(frozen.len(), 2);
    assert_eq!(
        frozen[1].candidate.origin_seq,
        frozen[0].candidate.origin_seq + 1
    );
    assert_eq!(
        frozen[1].candidate.previous_mutation_id,
        Some(frozen[0].candidate.mutation_id)
    );
    for _ in 0..2 {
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
        assert_eq!(
            PlaylistRepository::name(fixture.host.as_ref(), playlist)
                .unwrap()
                .as_deref(),
            Some("saved replica playlist"),
        );
        assert!(fixture
            .replica
            .pending_local_mutations(10)
            .unwrap()
            .is_empty());
        let mut expected = vec![playlist, second];
        expected.sort();
        let mut actual =
            PlaylistRepository::list(fixture.host.as_ref(), fixture.host_root).unwrap();
        actual.sort();
        assert_eq!(actual, expected);
        let commits = echo_core::application::ports::HostCommitLedgerPort::published_commits_after(
            fixture.host.as_ref(),
            fixture.peer.binding,
            echo_core::domain::sync::CommitSeq::from_u64(0),
            [0; 32],
            10,
        )
        .unwrap();
        for mutation in &frozen {
            assert!(
                commits.iter().any(|commit| {
                    let body: serde_json::Value =
                        serde_json::from_str(&commit.canonical_json).unwrap();
                    body["mutation"]["mutation_id"]
                        == serde_json::json!(mutation.candidate.mutation_id)
                }),
                "the host must accept the original frozen event identity"
            );
        }
    }
}

#[tokio::test]
/// A caught-up peer reads one host page and leaves the local writer idle.
async fn an_idle_cycle_reaches_the_host_exactly_once() {
    let fixture = LanMergeFixture::new().await;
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
    assert!(
        SongRepository::by_id(fixture.replica.as_ref(), fixture.host_song)
            .unwrap()
            .is_some(),
        "the first cycle materializes the host's existing catalog"
    );
    let after_warmup = fixture.host_pulls.load(Ordering::Relaxed);
    let (sender, wakes) = std::sync::mpsc::channel();
    fixture.replica.register_sync_waker(sender);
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
    assert_eq!(
        fixture.host_pulls.load(Ordering::Relaxed) - after_warmup,
        1,
        "a caught-up cycle reads one commit page, not one per phase"
    );
    assert!(
        wakes.try_recv().is_err(),
        "an idle replica cycle must not schedule another cycle through the writer"
    );
}

#[tokio::test]
#[ignore = "513 real host publications exceed the governance time budget; re-enable after the rate optimization"]
async fn native_pull_drains_more_than_one_commit_page_without_losing_local_work() {
    use echo_core::domain::entities::Song;
    use echo_core::domain::ids::{RelativeMediaPath, Revision, SongId};
    let started = Instant::now();
    let fixture = LanMergeFixture::new().await;
    eprintln!("native 513: fixture ready after {:?}", started.elapsed());
    let local_song = SongId::new();
    SongRepository::upsert(
        fixture.replica.as_ref(),
        &Song::new(
            local_song,
            fixture.root,
            RelativeMediaPath::new("media/local.flac").unwrap(),
            Revision::INITIAL,
        ),
    )
    .unwrap();
    let queued = fixture.replica.pending_local_mutations(512).unwrap();
    let mut previous = fixture.host_mutation;
    let mut last = None;
    let publishing = Instant::now();
    for sequence in 2..=513 {
        let (checkpoint, mutation) = publish_test_song(
            &fixture.host,
            fixture.peer.binding,
            SongId::new(),
            sequence,
            Some(previous),
            vec![],
        );
        previous = mutation;
        last = Some(checkpoint);
        if sequence % 32 == 0 || sequence == 513 {
            eprintln!(
                "native 513: host sequence {sequence}/513 after {:?}",
                publishing.elapsed()
            );
        }
    }
    let queue = ScopedLocalQueue {
        database: fixture.replica.as_ref(),
        root: fixture.root,
    };
    let pulling = Instant::now();
    fixture
        .provisioner
        .pull_host_changes(&fixture.client, &fixture.peer, &fixture.endpoint, &queue)
        .await
        .unwrap();
    eprintln!(
        "native 513: pull finished after {:?}, total {:?}",
        pulling.elapsed(),
        started.elapsed()
    );
    assert_eq!(
        queue
            .replica_checkpoint(fixture.peer.host_device_id)
            .unwrap(),
        last.unwrap()
    );
    assert_eq!(
        fixture.replica.all_in_root(fixture.root).unwrap().len(),
        514
    );
    assert_eq!(
        fixture.replica.pending_local_mutations(512).unwrap(),
        queued
    );
}

#[tokio::test]
#[ignore = "large loopback fixture exercises disk-backed sync and is run separately"]
async fn native_merge_drains_more_than_512_local_additions() {
    use echo_core::application::ports::PlaylistRepository;
    use echo_core::domain::ids::PlaylistId;
    let fixture = LanMergeFixture::new().await;
    // Pair an empty replica first, then add more than one upload page locally.
    fixture
        .replica
        .ensure_replica_sync_baseline(fixture.peer.binding, fixture.root)
        .unwrap();
    for index in 0..513 {
        PlaylistRepository::create(
            fixture.replica.as_ref(),
            PlaylistId::new(),
            fixture.root,
            &format!("Local playlist {index}"),
        )
        .unwrap();
    }
    fixture
        .replica
        .ensure_replica_sync_baseline(fixture.peer.binding, fixture.root)
        .unwrap();
    assert_eq!(
        fixture.replica.pending_local_mutations(512).unwrap().len(),
        512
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
        .unwrap();
    assert!(fixture
        .replica
        .pending_local_mutations(512)
        .unwrap()
        .is_empty());
    assert_eq!(
        fixture.host.all_in_root(fixture.host_root).unwrap().len(),
        1
    );
    assert!(fixture.checkpoint.observed.load(Ordering::Relaxed));
    assert_eq!(
        PlaylistRepository::list(fixture.host.as_ref(), fixture.host_root)
            .unwrap()
            .len(),
        513
    );
    assert_eq!(
        PlaylistRepository::list(fixture.replica.as_ref(), fixture.root)
            .unwrap()
            .len(),
        513
    );
}

#[tokio::test]
async fn native_enrollment_persists_host_manifests_before_downloading_audio() {
    use echo_core::domain::ids::SongId;
    let fixture = LanMergeFixture::new().await;
    let song = SongId::new();
    let manifest = SharedResourceManifest::new(
        SharedResourceKind::Audio,
        ResourceDigest::from_bytes(*blake3::hash(b"not seeded on host").as_bytes()),
        18,
        "audio/flac".into(),
        &format!("media/{song}.flac"),
    )
    .unwrap();
    publish_test_song(
        &fixture.host,
        fixture.peer.binding,
        song,
        2,
        Some(fixture.host_mutation),
        vec![manifest.clone()],
    );

    // The host resource store deliberately lacks these bytes. Catalog enrollment
    // must finish first so a later media transfer can resume from durable state.
    fixture
        .provisioner
        .enroll_peer_snapshot(&fixture.client, &fixture.peer, &fixture.endpoint)
        .await
        .unwrap();

    assert!(fixture
        .replica
        .replica_enrollment_complete(fixture.peer.host_device_id)
        .unwrap());
    let sets = fixture
        .replica
        .pending_remote_resource_sets(fixture.root)
        .unwrap();
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0].0, ObjectKey::Song(song));
    assert_eq!(sets[0].1[0].manifest, manifest);
    assert!(fixture
        .resources
        .verify_complete(fixture.peer.binding, &ResourceRefDto::from(&manifest))
        .is_err());
}

/// An incremental commit page must land its catalog objects even when the host
/// cannot serve the referenced bytes yet. Media is attached afterwards from the
/// durable manifests, exactly like snapshot enrollment, so a stalled transfer
/// cannot park song and playlist updates behind it.
#[tokio::test]
async fn native_incremental_applies_objects_before_audio_arrives() {
    use echo_core::domain::ids::SongId;
    let fixture = LanMergeFixture::new().await;
    let song = SongId::new();
    let manifest = SharedResourceManifest::new(
        SharedResourceKind::Audio,
        ResourceDigest::from_bytes(*blake3::hash(b"incremental bytes not on host").as_bytes()),
        18,
        "audio/flac".into(),
        &format!("media/{song}.flac"),
    )
    .unwrap();
    publish_test_song(
        &fixture.host,
        fixture.peer.binding,
        song,
        2,
        Some(fixture.host_mutation),
        vec![manifest.clone()],
    );

    let queue = ScopedLocalQueue {
        database: fixture.replica.as_ref(),
        root: fixture.root,
    };
    let pulled = tokio::time::timeout(
        Duration::from_secs(5),
        fixture.provisioner.pull_host_changes(
            &fixture.client,
            &fixture.peer,
            &fixture.endpoint,
            &queue,
        ),
    )
    .await
    .expect("object application must not wait for the media transfer");
    pulled.unwrap();

    // The object exists, is explicitly unavailable rather than absent, and its
    // verified bytes are still outstanding for publication to attach later.
    let projected = SongRepository::by_id(fixture.replica.as_ref(), song)
        .unwrap()
        .expect("incremental page must materialize the song without its bytes");
    assert!(
        !projected.availability().is_playable(),
        "a confirmed remote song without its bytes must stay unavailable"
    );
    let sets = fixture
        .replica
        .pending_remote_resource_sets(fixture.root)
        .unwrap();
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0].0, ObjectKey::Song(song));
    assert_eq!(sets[0].1[0].manifest, manifest);
    assert!(fixture
        .resources
        .verify_complete(fixture.peer.binding, &ResourceRefDto::from(&manifest))
        .is_err());
}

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
