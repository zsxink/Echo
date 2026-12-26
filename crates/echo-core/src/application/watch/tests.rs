use super::*;
use crate::application::ports::{OperationResourceKind, SongRepository};
use crate::application::scan::{ScanCancelToken, StartScan};
use crate::application::testing::ScanFixture;
use crate::domain::entities::SongAvailability;
use crate::domain::ids::{LibraryRootId, OperationId, RelativeMediaPath};
use crate::domain::state::OperationState;

fn event(fixture: &ScanFixture, kind: FileEventKind, path: &str) -> FileEvent {
    let path = if path.starts_with("media/") {
        path.to_owned()
    } else {
        format!("media/{path}")
    };
    FileEvent {
        root: fixture.root,
        path: RelativeMediaPath::new(&path).expect("valid path"),
        kind,
    }
}

fn created(fixture: &ScanFixture, path: &str) -> FileEvent {
    event(fixture, FileEventKind::Created, path)
}

fn removed(fixture: &ScanFixture, path: &str) -> FileEvent {
    event(fixture, FileEventKind::Removed, path)
}

/// A coordinator with recorded outcomes for assertions.
struct Recorded {
    coordinator: WatchCoordinator,
    rescans: Arc<Mutex<Vec<RescanReason>>>,
}

fn coordinator(fixture: &ScanFixture) -> Recorded {
    let rescans = Arc::new(Mutex::new(Vec::new()));
    let rescans_sink = Arc::clone(&rescans);
    let coordinator = WatchCoordinator::new(
        Arc::clone(&fixture.deps),
        Arc::new(fixture.supervisor.clone()),
        WatchCallbacks {
            active_operations: Box::new(Vec::new),
            request_rescan: Box::new(move |reason| {
                rescans_sink.lock().unwrap().push(reason);
            }),
        },
    );
    Recorded {
        coordinator,
        rescans,
    }
}

#[test]
fn watch_events_converge_under_out_of_order_and_duplicate_delivery() {
    let fixture = ScanFixture::new();
    fixture.write_file("a.mp3", b"audio-a");
    fixture.write_file("b.mp3", b"audio-b");
    fixture.set_audio("a.mp3", "A", 1_000);
    fixture.set_audio("b.mp3", "B", 1_000);
    let recorded = coordinator(&fixture);

    // Out-of-order + duplicated creates for two files (the adapter may
    // deliver any order; duplicates are idempotent by path identity).
    let _ = recorded
        .coordinator
        .handle_event(created(&fixture, "b.mp3"))
        .unwrap();
    let _ = recorded
        .coordinator
        .handle_event(created(&fixture, "a.mp3"))
        .unwrap();
    let _ = recorded
        .coordinator
        .handle_event(created(&fixture, "b.mp3"))
        .unwrap();

    let songs = fixture.all_songs();
    assert_eq!(songs.len(), 2, "no duplicate records for duplicate events");
    assert!(songs
        .iter()
        .all(|song| song.availability() == SongAvailability::Available));

    // A lost Created (only Modified arrives) still reconciles.
    fixture.write_file("c.mp3", b"audio-c");
    fixture.set_audio("c.mp3", "C", 1_000);
    let _ = recorded
        .coordinator
        .handle_event(event(&fixture, FileEventKind::Modified, "c.mp3"))
        .unwrap();
    assert_eq!(fixture.all_songs().len(), 3);

    // Remove converges to Missing, keeping the UUID; a later re-create
    // restores the SAME record.
    let c_path = fixture.path("c.mp3");
    let c_id = song_by_path(&fixture, &c_path).unwrap().unwrap().id();
    let _ = recorded
        .coordinator
        .handle_event(removed(&fixture, "c.mp3"))
        .unwrap();
    assert_eq!(
        song_by_path(&fixture, &c_path)
            .unwrap()
            .unwrap()
            .availability(),
        SongAvailability::Missing
    );
    let _ = recorded
        .coordinator
        .handle_event(created(&fixture, "c.mp3"))
        .unwrap();
    let restored = song_by_path(&fixture, &c_path).unwrap().unwrap();
    assert_eq!(restored.id(), c_id, "re-created file reuses the record");
    assert_eq!(restored.availability(), SongAvailability::Available);
}

#[test]
fn rename_keeps_the_uuid() {
    let fixture = ScanFixture::new();
    fixture.write_file("old.mp3", b"audio");
    fixture.set_audio("old.mp3", "Song", 1_000);
    let recorded = coordinator(&fixture);
    let _ = recorded
        .coordinator
        .handle_event(created(&fixture, "old.mp3"))
        .unwrap();
    let song = song_by_path(&fixture, &fixture.path("old.mp3"))
        .unwrap()
        .unwrap();

    // Rename on disk + event.
    fixture.write_file("new.mp3", b"audio");
    fixture.remove_file("old.mp3");
    let _ = recorded
        .coordinator
        .handle_event(event(
            &fixture,
            FileEventKind::Renamed {
                from: RelativeMediaPath::new("media/old.mp3").unwrap(),
            },
            "new.mp3",
        ))
        .unwrap();

    let moved = song_by_path(&fixture, &fixture.path("new.mp3"))
        .unwrap()
        .expect("record at the new path");
    assert_eq!(moved.id(), song.id(), "rename keeps the UUID");
    assert!(
        song_by_path(&fixture, &fixture.path("old.mp3"))
            .unwrap()
            .is_none(),
        "no record lingers at the old path"
    );
}

#[test]
fn claimed_paths_defer_until_the_operation_publishes() {
    let fixture = ScanFixture::new();
    fixture.write_file("importing.mp3", b"importing-bytes");
    let recorded = coordinator(&fixture);

    // An import operation holds the target claim, still copying.
    let operation = OperationId::new();
    let reserved = crate::domain::ids::SongId::new();
    crate::application::ports::OperationJournalRepository::ensure_operation(
        &fixture.database,
        operation,
        fixture.root,
        "import",
        Some(reserved),
    )
    .unwrap();
    let mut item = crate::application::ports::OperationItem {
        kind: OperationResourceKind::Audio,
        state: OperationState::CopyPending,
        song: Some(reserved),
        source: None,
        staging_path: None,
        target_path: RelativeMediaPath::new("media/importing.mp3").unwrap(),
        expected_hash: "a".repeat(64),
        item_key: "audio".to_owned(),
        claim_key: RelativeMediaPath::new("media/importing.mp3")
            .unwrap()
            .identity_key()
            .to_owned(),
    };
    crate::application::ports::OperationJournalRepository::upsert_item(
        &fixture.database,
        operation,
        item.clone(),
    )
    .unwrap();

    let outcome = recorded
        .coordinator
        .handle_event(created(&fixture, "importing.mp3"))
        .unwrap();
    assert_eq!(
        outcome,
        EventOutcome::Deferred { operation },
        "the in-flight import owns the path; the event is deferred"
    );
    assert!(
        fixture.all_songs().is_empty(),
        "no record is created while the claim is active"
    );
    item.state = OperationState::FailedRecoverable;
    crate::application::ports::OperationJournalRepository::upsert_item(
        &fixture.database,
        operation,
        item,
    )
    .unwrap();
    assert_eq!(
        recorded
            .coordinator
            .handle_event(created(&fixture, "importing.mp3"))
            .unwrap(),
        EventOutcome::Deferred { operation },
        "a recoverable published claim keeps owning the path until recovery"
    );
    assert!(fixture.all_songs().is_empty());
}

#[test]
fn published_files_reuse_the_persisted_journal_reserved_song_id() {
    let fixture = ScanFixture::new();
    fixture.write_file("published.mp3", b"published-bytes");
    fixture.set_audio("published.mp3", "Published", 1_000);
    let recorded = coordinator(&fixture);

    // The import published the file (PublishApplied) but the DB commit
    // has not happened yet: the event races the operation.
    let operation = OperationId::new();
    let reserved = crate::domain::ids::SongId::new();
    crate::application::ports::OperationJournalRepository::ensure_operation(
        &fixture.database,
        operation,
        fixture.root,
        "import",
        Some(reserved),
    )
    .unwrap();
    let item = crate::application::ports::OperationItem {
        kind: OperationResourceKind::Audio,
        state: OperationState::PublishApplied,
        song: Some(reserved),
        source: None,
        staging_path: None,
        target_path: RelativeMediaPath::new("media/published.mp3").unwrap(),
        expected_hash: "a".repeat(64),
        item_key: "audio".to_owned(),
        claim_key: RelativeMediaPath::new("media/published.mp3")
            .unwrap()
            .identity_key()
            .to_owned(),
    };
    crate::application::ports::OperationJournalRepository::upsert_item(
        &fixture.database,
        operation,
        item,
    )
    .unwrap();
    let outcome = recorded
        .coordinator
        .handle_event(created(&fixture, "published.mp3"))
        .unwrap();
    assert_eq!(
        outcome,
        EventOutcome::Applied {
            song: reserved,
            created: true,
        },
        "the event completes the record under the reserved identity"
    );
    let songs = fixture.all_songs();
    assert_eq!(songs.len(), 1);
    assert_eq!(
        songs[0].id(),
        reserved,
        "UUID equals the journal reservation — never a second UUID"
    );
    assert_eq!(songs[0].title(), Some("Published"));
}

#[test]
fn full_scan_buffers_events_and_release_replays_them() {
    let fixture = ScanFixture::new();
    fixture.write_file("a.mp3", b"audio-a");
    fixture.set_audio("a.mp3", "A", 1_000);
    fixture.write_file("b.mp3", b"audio-b");
    fixture.set_audio("b.mp3", "B", 1_000);
    let recorded = coordinator(&fixture);

    // A scan starts (its token is registered with the supervisor). A slow
    // probe keeps it in flight long enough to observe the buffering.
    let deps = ScanDeps {
        probe: Arc::new(crate::application::testing::small_fakes::SlowProbe::new(
            Arc::clone(&fixture.deps.probe),
            std::time::Duration::from_millis(80),
        )),
        ..ScanDeps::clone(&fixture.deps)
    };
    let supervisor = fixture.supervisor.clone();
    let root = fixture.root;
    let scan_thread = std::thread::spawn(move || StartScan::new(&deps, &supervisor).run(root));
    // Wait until the scan registers (is_scanning) — bounded spin.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !fixture.supervisor.is_scanning(root) {
        assert!(
            std::time::Instant::now() < deadline,
            "scan never registered"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    // Events during the scan are buffered, not applied.
    let outcome = recorded
        .coordinator
        .handle_event(created(&fixture, "b.mp3"))
        .unwrap();
    assert_eq!(outcome, EventOutcome::Buffered);
    assert_eq!(recorded.coordinator.buffered().len(), 1);

    let summary = scan_thread.join().unwrap().expect("scan ok");
    assert_eq!(
        summary.progress.state,
        crate::domain::state::scan::ScanState::Completed
    );
    // The scan itself created both files; the buffered event replays
    // idempotently afterwards (fast-skip → Ignored is fine — either way
    // there is exactly one record per file and no second UUID).
    let outcomes = recorded.coordinator.release_buffer().unwrap();
    assert_eq!(outcomes.len(), 1);
    assert!(matches!(
        outcomes.first(),
        Some(EventOutcome::Applied { .. } | EventOutcome::Ignored)
    ));
    assert_eq!(
        fixture.all_songs().len(),
        2,
        "still exactly one record per file"
    );
}

#[test]
fn overflow_and_unclassifiable_degrade_to_rescan_requests() {
    let fixture = ScanFixture::new();
    let recorded = coordinator(&fixture);

    // Watcher overflow: the sentinel event.
    let outcome = recorded
        .coordinator
        .handle_event(FileEvent {
            root: fixture.root,
            path: RelativeMediaPath::new(crate::application::ports::RESCAN_SENTINEL).unwrap(),
            kind: FileEventKind::RescanNeeded,
        })
        .unwrap();
    assert_eq!(
        outcome,
        EventOutcome::RescanRequested(RescanReason::WatcherOverflow)
    );
    // Unclassifiable rename: a rescan signal on a real path.
    let outcome = recorded
        .coordinator
        .handle_event(FileEvent {
            root: fixture.root,
            path: RelativeMediaPath::new("somewhere.mp3").unwrap(),
            kind: FileEventKind::RescanNeeded,
        })
        .unwrap();
    assert_eq!(
        outcome,
        EventOutcome::RescanRequested(RescanReason::UnclassifiableRename)
    );
    let rescans = recorded.rescans.lock().unwrap().clone();
    assert_eq!(
        rescans,
        vec![
            RescanReason::WatcherOverflow,
            RescanReason::UnclassifiableRename
        ]
    );
}

#[test]
fn scripted_stability_is_respected_by_the_case_level() {
    // The port-level scripted source (out-of-order + duplicate frames)
    // feeds the same coordinator loop the runtime uses.
    use crate::application::ports::FileEventSource as _;
    let fixture = ScanFixture::new();
    fixture.write_file("a.mp3", b"audio-a");
    fixture.set_audio("a.mp3", "A", 1_000);
    let recorded = coordinator(&fixture);

    let source = crate::application::testing::ScriptedFileEvents::new(vec![
        created(&fixture, "a.mp3"),
        created(&fixture, "a.mp3"),
    ]);
    let mut subscription = source.subscribe(fixture.root).unwrap();
    let mut outcomes = Vec::new();
    while let Some(event) = subscription.recv().unwrap() {
        outcomes.push(recorded.coordinator.handle_event(event).unwrap());
    }
    assert_eq!(outcomes.len(), 2);
    assert!(matches!(outcomes[0], EventOutcome::Applied { .. }));
    // The duplicate frame finds the record already present and unchanged:
    // the pipeline fast-skips it — idempotent, no second record.
    assert!(matches!(outcomes[1], EventOutcome::Ignored));
    assert_eq!(fixture.all_songs().len(), 1, "duplicates collapse");
}

#[test]
fn events_for_unknown_files_are_ignored_cleanly() {
    let fixture = ScanFixture::new();
    let recorded = coordinator(&fixture);
    // Removed for a file Echo never knew.
    let outcome = recorded
        .coordinator
        .handle_event(removed(&fixture, "ghost.mp3"))
        .unwrap();
    assert_eq!(outcome, EventOutcome::Ignored);
    // Created but the file vanished before reconciliation.
    let outcome = recorded
        .coordinator
        .handle_event(created(&fixture, "vanishing.mp3"))
        .unwrap();
    assert_eq!(outcome, EventOutcome::Ignored);
    assert!(fixture.all_songs().is_empty());
    // Scan cancellation token still usable afterwards.
    let token = ScanCancelToken::new();
    token.cancel();
    assert!(token.is_cancelled());
    let _ = LibraryRootId::new();
}

fn song_by_path(
    fixture: &ScanFixture,
    path: &RelativeMediaPath,
) -> Result<Option<crate::domain::entities::Song>, Error> {
    SongRepository::by_path(&fixture.database, fixture.root, path)
}

#[test]
fn changed_rename_does_not_reuse_the_old_identity_or_import_duplicate_audio() {
    let fixture = ScanFixture::new();
    let watch = coordinator(&fixture).coordinator;
    let renamed = |from: &str, to: &str| {
        event(
            &fixture,
            FileEventKind::Renamed {
                from: fixture.path(from),
            },
            to,
        )
    };
    fixture.write_file("old.mp3", b"old");
    fixture.set_audio("old.mp3", "Original", 1_000);
    watch
        .handle_event(renamed("unknown.mp3", "old.mp3"))
        .unwrap();
    let old = fixture.all_songs()[0].id();
    fixture.remove_file("old.mp3");
    fixture.write_file("new.mp3", b"replacement");
    fixture.set_audio("new.mp3", "Replacement", 1_000);
    let result = watch.handle_event(renamed("old.mp3", "new.mp3")).unwrap();
    let EventOutcome::Applied {
        song: new,
        created: true,
    } = result
    else {
        panic!("expected replacement, got {result:?}")
    };
    assert_ne!(old, new);
    assert_eq!(
        song_by_path(&fixture, &fixture.path("old.mp3"))
            .unwrap()
            .unwrap()
            .availability(),
        SongAvailability::Missing
    );

    fixture.write_file("second-copy.mp3", b"replacement");
    fixture.set_audio("second-copy.mp3", "Copy", 1_000);
    assert_eq!(
        watch
            .handle_event(created(&fixture, "second-copy.mp3"))
            .unwrap(),
        EventOutcome::Ignored
    );
    assert_eq!(fixture.all_songs().len(), 2);
    assert!(fixture
        .issues(0)
        .iter()
        .any(|issue| issue.code() == "duplicate_content"));

    fixture.remove_file("new.mp3");
    watch.handle_event(renamed("new.mp3", "gone.mp3")).unwrap();
    assert_eq!(
        song_by_path(&fixture, &fixture.path("new.mp3"))
            .unwrap()
            .unwrap()
            .availability(),
        SongAvailability::Missing
    );
    watch
        .handle_event(created(&fixture, "second-copy.mp3"))
        .unwrap();
    let restored = song_by_path(&fixture, &fixture.path("second-copy.mp3"))
        .unwrap()
        .unwrap();
    assert_eq!(restored.id(), new);
    assert_eq!(restored.availability(), SongAvailability::Available);
}

#[test]
fn historical_publication_events_and_unreadable_media_do_not_create_songs() {
    let fixture = ScanFixture::new();
    let watch = coordinator(&fixture).coordinator;
    let historical = FileEvent {
        root: fixture.root,
        kind: FileEventKind::Created,
        path: RelativeMediaPath::new("echo/media/old/old.flac").unwrap(),
    };
    assert_eq!(
        watch.handle_event(historical).unwrap(),
        EventOutcome::Ignored
    );
    fixture.write_file("bad.mp3", b"not music");
    assert_eq!(
        watch.handle_event(created(&fixture, "bad.mp3")).unwrap(),
        EventOutcome::Ignored
    );
    assert!(fixture.all_songs().is_empty());
}

#[test]
fn terminal_runtime_claim_is_ignored_but_a_published_claim_requires_its_reserved_id() {
    use crate::application::ports::OperationJournalRepository;
    let fixture = ScanFixture::new();
    let operation = OperationId::new();
    let path = fixture.path("done.mp3");
    fixture
        .database
        .ensure_operation(operation, fixture.root, "import", None)
        .unwrap();
    let mut item = OperationItem {
        kind: OperationResourceKind::Audio,
        state: OperationState::Completed,
        song: None,
        source: None,
        staging_path: None,
        target_path: path.clone(),
        expected_hash: "a".repeat(64),
        item_key: "audio".to_owned(),
        claim_key: path.identity_key().to_owned(),
    };
    fixture
        .database
        .upsert_item(operation, item.clone())
        .unwrap();
    let watch = WatchCoordinator::new(
        Arc::clone(&fixture.deps),
        Arc::new(fixture.supervisor.clone()),
        WatchCallbacks {
            active_operations: Box::new(move || vec![operation]),
            ..WatchCallbacks::noop()
        },
    );
    assert_eq!(watch.claim_outcome(fixture.root, &path).unwrap(), None);
    item.state = OperationState::PublishApplied;
    assert!(matches!(
        watch.apply_claim(fixture.root, operation, &item, &path),
        Err(Error::InvariantViolation { .. })
    ));
    assert!(fixture.all_songs().is_empty());
}
