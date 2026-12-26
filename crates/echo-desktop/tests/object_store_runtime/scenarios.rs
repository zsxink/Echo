#![allow(clippy::wildcard_imports)]
use super::support::*;
use echo_core::application::object_store::Catalog;
use echo_core::application::ports::{DeviceIdProvider, LocalLibraryEditPort};
use echo_core::domain::ids::SongId;
use echo_core::domain::object_store::{Kind, ObjectKey, Record};
use echo_desktop::runtime::object_store::{
    EventOutcome, FlushOutcome, IgnoreReason, ObjectStoreEvent, ObjectStorePhase, RoundOutcome,
    WaitOutcome,
};
use std::time::Duration;

#[test]
fn idle_runtime_has_no_polling_and_events_start_single_rounds() {
    let f = RuntimeFixture::new();
    assert_eq!(f.transport.connects(), 0);
    assert_eq!(f.store.head_reads(), 0);
    assert_eq!(f.store.publications(), 0);
    assert_eq!(f.runtime.wait(Duration::from_millis(30)), WaitOutcome::Idle);
    assert_eq!(f.transport.connects(), 0);

    f.save_plays(1);
    let outcome = f.saved_play_event(1);
    assert_eq!(outcome, EventOutcome::Ignored(IgnoreReason::BelowThreshold));
    assert_eq!(f.transport.connects(), 0);
    assert_eq!(f.store.head_reads(), 0);
    assert_eq!(f.runtime.wait(Duration::from_millis(30)), WaitOutcome::Idle);
    assert_eq!(f.transport.connects(), 0);

    let summary = f.sync_and_wait(ObjectStoreEvent::ForegroundResumed);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.transport.connects(), 1);
    assert_eq!(f.latest_stats(), Some(1));
    let reads = f.store.head_reads();
    let publications = f.store.publications();
    assert_eq!(
        f.runtime.wait(Duration::from_millis(80)),
        WaitOutcome::Completed(summary)
    );
    assert_eq!(f.store.head_reads(), reads);
    assert_eq!(f.store.publications(), publications);
    assert_eq!(f.transport.connects(), 1);
    assert_eq!(f.runtime.status().active_round, None);
    assert_eq!(f.runtime.status().phase, ObjectStorePhase::Idle);

    f.save_plays(1);
    assert_eq!(
        f.saved_play_event(1),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    let summary = f.sync_and_wait(ObjectStoreEvent::NetworkRestored);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(2));
}

#[test]
fn other_sync_background_and_exit_merge_plays_into_one_latest_batch() {
    let f = RuntimeFixture::new();
    assert_eq!(f.threshold, 4);

    f.save_plays(2);
    assert_eq!(
        f.saved_play_event(2),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    f.save_plays(1);
    assert_eq!(
        f.saved_play_event(1),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    assert_eq!(f.transport.connects(), 0);
    f.save_plays(1);
    let summary = f.sync_and_wait(ObjectStoreEvent::SavedPlays(1));
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(4));
    assert_eq!(f.store.publications(), 1);
    assert_eq!(f.stats_record_count(), 1);
    assert_eq!(f.runtime.status().saved_plays, 0);

    // Below-threshold plays are still merged when another sync task runs.
    f.save_plays(2);
    assert_eq!(
        f.saved_play_event(2),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    let summary = f.sync_and_wait(ObjectStoreEvent::OtherSyncTask);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(6));
    assert_eq!(f.store.publications(), 2);
    assert_eq!(f.stats_record_count(), 1);

    // Background flush ignores the window threshold but still sends one latest value.
    f.save_plays(3);
    assert_eq!(
        f.saved_play_event(3),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    let FlushOutcome::Completed(summary) = f.runtime.background(Duration::from_secs(5)) else {
        panic!("background flush did not complete");
    };
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(9));
    assert_eq!(f.store.publications(), 3);
    assert_eq!(f.stats_record_count(), 1);

    // Exit flush sends remaining plays within the configured bound.
    f.save_plays(2);
    assert_eq!(
        f.saved_play_event(2),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    let FlushOutcome::Completed(summary) = f.runtime.shutdown(Duration::from_secs(5)) else {
        panic!("exit flush did not complete");
    };
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(11));
    assert_eq!(f.store.publications(), 4);
    assert_eq!(f.stats_record_count(), 1);
    let connects = f.transport.connects();
    assert_eq!(
        f.runtime.notify(ObjectStoreEvent::ManualSync),
        EventOutcome::Ignored(IgnoreReason::ShuttingDown)
    );
    assert_eq!(f.transport.connects(), connects);
}

#[test]
fn confirmation_clears_only_covered_plays_and_keeps_new_plays() {
    let f = RuntimeFixture::new();
    f.save_plays(1);
    assert_eq!(
        f.saved_play_event(1),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    f.store.block_next_publish();
    assert!(matches!(
        f.runtime.notify(ObjectStoreEvent::ManualSync),
        EventOutcome::Started(_)
    ));
    assert!(f.store.wait_until_publish_blocked(Duration::from_secs(5)));
    f.save_plays(1);
    assert_eq!(
        f.saved_play_event(1),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    assert_eq!(f.runtime.status().saved_plays, 2);
    f.store.release_publish();
    let WaitOutcome::Completed(first) = f.runtime.wait(Duration::from_secs(5)) else {
        panic!("first round did not complete");
    };
    // The local play committed while the batch was frozen, so the directory
    // moved under the publisher. The frozen batch stays resumable and both
    // plays remain pending; no confirmation is lost or applied to new work.
    assert_eq!(first.outcome, RoundOutcome::Conflict);
    assert!(first.frozen_batch);
    assert_eq!(f.latest_stats(), Some(1));
    assert_eq!(f.runtime.status().saved_plays, 2);
    assert_eq!(f.store.publications(), 1);

    let FlushOutcome::Completed(second) = f.runtime.background(Duration::from_secs(5)) else {
        panic!("second flush did not complete");
    };
    assert!(matches!(second.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(2));
    assert_eq!(f.runtime.status().saved_plays, 0);
    assert_eq!(f.store.publications(), 2);
    assert!(!f.has_frozen_batch(f.root));
}

#[test]
fn lost_ack_reopen_confirms_once_and_only_sends_uncovered_plays() {
    let f = RuntimeFixture::new();
    f.save_plays(2);
    let summary = f.sync_and_wait(ObjectStoreEvent::ManualSync);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(2));
    assert_eq!(f.store.publications(), 1);

    f.store.lose_next_response();
    f.save_plays(1);
    assert_eq!(
        f.saved_play_event(1),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    let outcome = f.runtime.notify(ObjectStoreEvent::ManualSync);
    assert!(matches!(outcome, EventOutcome::Started(_)));
    let WaitOutcome::Completed(lost) = f.runtime.wait(Duration::from_secs(5)) else {
        panic!("lost-response round did not finish");
    };
    assert!(lost.frozen_batch, "lost ack must retain the frozen batch");
    assert!(f.has_frozen_batch(f.root));
    assert_eq!(f.latest_stats(), Some(3));
    assert_eq!(f.store.publications(), 2);
    assert_eq!(f.runtime.status().saved_plays, 1);

    // A new play arrives while the first batch is frozen.
    f.save_plays(1);
    assert_eq!(
        f.saved_play_event(1),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    assert_eq!(f.runtime.status().saved_plays, 2);

    let f = f.reopen_runtime();
    let summary = f.sync_and_wait(ObjectStoreEvent::ForegroundResumed);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(
        f.latest_stats(),
        Some(4),
        "resume confirms old batch and sends only the new play"
    );
    assert_eq!(f.stats_record_count(), 1);
    assert_eq!(f.store.publications(), 3);
    assert!(!f.has_frozen_batch(f.root));
    assert_eq!(f.runtime.status().saved_plays, 0);

    // A second reopen catches up without uploading or confirming again.
    let pages = f.store.page_writes();
    let f = f.reopen_runtime();
    let summary = f.sync_and_wait(ObjectStoreEvent::ForegroundResumed);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(4));
    assert_eq!(f.store.publications(), 3);
    assert_eq!(f.store.page_writes(), pages);
}

#[test]
fn enabled_event_starts_round_for_disabled_configured_library() {
    let f = RuntimeFixture::new_disabled();
    f.save_plays(2);
    assert_eq!(f.transport.connects(), 0);
    let summary = f.sync_and_wait(ObjectStoreEvent::Enabled);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(2));
    assert_eq!(f.store.publications(), 1);
    let config = f.runtime.vault().load_config(f.root).unwrap().unwrap();
    assert!(config.enabled);
}

#[test]
fn converged_manual_sync_checks_head_once_and_pending_favorite_publishes() {
    let f = RuntimeFixture::new();
    let head_version = f.store.head_version().unwrap();
    let summary = f.sync_and_wait(ObjectStoreEvent::ManualSync);
    assert_eq!(
        summary.outcome,
        RoundOutcome::Synced {
            version: head_version
        }
    );
    assert_eq!(
        f.store.head_reads(),
        1,
        "a converged manual sync must only check the remote head once"
    );
    assert_eq!(f.store.page_writes(), 0);
    assert_eq!(f.store.publications(), 0);

    let edits: &dyn LocalLibraryEditPort =
        f.deps.uow.local_library_edits().expect("local edit port");
    edits
        .set_library_favorite(
            f.deps.control.as_ref(),
            f.root,
            SongId::from_uuid(SONG),
            true,
            f.database.current_device_id(),
        )
        .unwrap();
    let summary = f.sync_and_wait(ObjectStoreEvent::ManualSync);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.store.publications(), 1);
    assert!(
        f.store.head_reads() > 1,
        "a pending local favorite must not take the unchanged fast path"
    );
    let catalog = Catalog::load(f.store.as_ref()).unwrap();
    let favorite = catalog
        .get(ObjectKey::uuid(Kind::Favorite, SONG))
        .expect("published favorite record");
    assert!(matches!(
        favorite,
        Record::Favorite { song_id, liked } if *song_id == SONG && *liked
    ));
}

#[test]
fn local_edit_during_head_read_is_not_swallowed_by_fast_path() {
    let f = RuntimeFixture::new();
    f.store.block_next_head();
    assert!(matches!(
        f.runtime.notify(ObjectStoreEvent::ManualSync),
        EventOutcome::Started(_)
    ));
    assert!(f.store.wait_until_head_blocked(Duration::from_secs(5)));
    let edits: &dyn LocalLibraryEditPort =
        f.deps.uow.local_library_edits().expect("local edit port");
    edits
        .set_library_favorite(
            f.deps.control.as_ref(),
            f.root,
            SongId::from_uuid(SONG),
            true,
            f.database.current_device_id(),
        )
        .unwrap();
    f.store.release_head();
    let WaitOutcome::Completed(summary) = f.runtime.wait(Duration::from_secs(5)) else {
        panic!("manual sync did not complete");
    };
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.store.publications(), 1);
    assert!(
        f.store.head_reads() > 1,
        "directory state changed during head read; the round must fall back"
    );
    let catalog = Catalog::load(f.store.as_ref()).unwrap();
    let favorite = catalog
        .get(ObjectKey::uuid(Kind::Favorite, SONG))
        .expect("favorite committed during head read must be published");
    assert!(matches!(
        favorite,
        Record::Favorite { song_id, liked } if *song_id == SONG && *liked
    ));
}
