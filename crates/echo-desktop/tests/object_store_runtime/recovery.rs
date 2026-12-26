#![allow(clippy::wildcard_imports)]
use super::support::*;
use echo_desktop::runtime::object_store::{
    EventOutcome, FlushOutcome, IgnoreReason, ObjectStoreEvent, ObjectStorePhase, RoundOutcome,
    WaitOutcome,
};
use std::time::Duration;

#[test]
fn rebuild_sqlite_from_directory_catches_up_without_duplicate_upload() {
    let f = RuntimeFixture::new();
    f.save_plays(2);
    let summary = f.sync_and_wait(ObjectStoreEvent::ManualSync);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(2));
    assert_eq!(f.store.publications(), 1);
    let version = f.store.head_version().unwrap();
    let pages = f.store.page_writes();
    assert!(f.binding_active(f.root));
    assert!(!f.has_frozen_batch(f.root));

    let f = f.reopen_with_fresh_sqlite();
    let summary = f.sync_and_wait(ObjectStoreEvent::ForegroundResumed);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(2));
    assert_eq!(
        f.store.publications(),
        1,
        "confirmed objects must not upload again"
    );
    assert_eq!(f.store.page_writes(), pages);
    assert_eq!(f.runtime.status().complete_version, Some(version));
    assert!(f.runtime.status().offline_complete);
    assert_eq!(f.runtime.status().pending_operations, 0);
    assert_eq!(f.runtime.status().pending_candidates, 0);
    assert_eq!(f.runtime.status().active_round, None);
    assert_eq!(f.runtime.status().phase, ObjectStorePhase::Idle);
    assert!(f.binding_active(f.root));
}

#[test]
fn background_timeout_cancels_round_and_next_event_continues() {
    let f = RuntimeFixture::new();
    f.save_plays(1);
    assert_eq!(
        f.saved_play_event(1),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    f.store.block_next_publish();
    assert!(matches!(
        f.runtime.notify(ObjectStoreEvent::Background),
        EventOutcome::Started(_)
    ));
    assert!(f.store.wait_until_publish_blocked(Duration::from_secs(5)));
    assert_eq!(f.runtime.background(f.budget), FlushOutcome::TimedOut);
    f.store.release_publish();
    let WaitOutcome::Completed(interrupted) = f.runtime.wait(Duration::from_secs(5)) else {
        panic!("cancelled round did not settle");
    };
    assert_eq!(interrupted.outcome, RoundOutcome::Stale);
    assert!(f.has_frozen_batch(f.root));
    assert_eq!(f.runtime.status().saved_plays, 1);
    assert_eq!(f.runtime.status().active_round, None);
    assert_eq!(f.runtime.status().phase, ObjectStorePhase::Idle);

    let FlushOutcome::Completed(summary) = f.runtime.background(Duration::from_secs(5)) else {
        panic!("next background flush did not complete");
    };
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(1));
    assert_eq!(f.store.publications(), 1);
    assert!(!f.has_frozen_batch(f.root));
    assert_eq!(f.runtime.status().saved_plays, 0);
}

#[test]
fn exit_timeout_is_bounded_and_next_launch_finishes_pending_work() {
    let f = RuntimeFixture::new();
    f.save_plays(1);
    assert_eq!(
        f.saved_play_event(1),
        EventOutcome::Ignored(IgnoreReason::BelowThreshold)
    );
    f.store.block_next_publish();
    assert!(matches!(
        f.runtime.notify(ObjectStoreEvent::Exit),
        EventOutcome::Started(_)
    ));
    assert!(f.store.wait_until_publish_blocked(Duration::from_secs(5)));
    assert_eq!(f.runtime.shutdown(f.budget), FlushOutcome::TimedOut);
    f.store.release_publish();
    let WaitOutcome::Completed(interrupted) = f.runtime.wait(Duration::from_secs(5)) else {
        panic!("cancelled exit round did not settle");
    };
    assert_eq!(interrupted.outcome, RoundOutcome::Stale);
    assert!(f.has_frozen_batch(f.root));
    assert_eq!(f.runtime.status().active_round, None);
    assert_eq!(
        f.runtime.notify(ObjectStoreEvent::ManualSync),
        EventOutcome::Ignored(IgnoreReason::ShuttingDown)
    );

    let f = f.reopen_runtime();
    let FlushOutcome::Completed(summary) = f.runtime.shutdown(Duration::from_secs(5)) else {
        panic!("next launch exit did not complete");
    };
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(1));
    assert_eq!(f.store.publications(), 1);
    assert!(!f.has_frozen_batch(f.root));
    assert_eq!(f.runtime.status().active_round, None);
    assert_eq!(f.runtime.status().saved_plays, 0);
    assert!(matches!(
        f.runtime.wait(Duration::from_millis(20)),
        WaitOutcome::Completed(_)
    ));
}
