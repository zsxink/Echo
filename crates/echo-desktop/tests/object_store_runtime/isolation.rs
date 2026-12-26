#![allow(clippy::wildcard_imports)]
use super::support::*;
use echo_core::application::ports::object_store::StoreError;
use echo_desktop::runtime::object_store::{
    EventOutcome, IgnoreReason, ObjectStoreEvent, ObjectStorePhase, RoundOutcome, StopOutcome,
    WaitOutcome,
};
use std::time::Duration;

#[test]
fn pause_stops_bounded_and_resume_continues_pending_work() {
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
    assert_eq!(f.runtime.pause_within(f.budget), StopOutcome::TimedOut);
    let config = f.runtime.vault().load_config(f.root).unwrap().unwrap();
    assert!(config.paused);
    assert!(config.enabled);
    assert!(f.runtime.status().paused);
    assert_eq!(f.runtime.status().phase, ObjectStorePhase::Paused);

    f.store.release_publish();
    let WaitOutcome::Completed(interrupted) = f.runtime.wait(Duration::from_secs(5)) else {
        panic!("paused round did not settle");
    };
    assert_eq!(interrupted.outcome, RoundOutcome::Stale);
    assert_eq!(f.runtime.status().phase, ObjectStorePhase::Paused);
    assert!(f.has_frozen_batch(f.root));
    let connects = f.transport.connects();
    assert_eq!(
        f.runtime.notify(ObjectStoreEvent::ManualSync),
        EventOutcome::Ignored(IgnoreReason::Paused)
    );
    assert_eq!(
        f.runtime.notify(ObjectStoreEvent::Background),
        EventOutcome::Ignored(IgnoreReason::Paused)
    );
    assert_eq!(f.transport.connects(), connects);

    assert!(matches!(f.runtime.resume(), EventOutcome::Started(_)));
    let WaitOutcome::Completed(summary) = f.runtime.wait(Duration::from_secs(5)) else {
        panic!("resumed round did not complete");
    };
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(1));
    assert_eq!(f.store.publications(), 1);
    assert!(!f.has_frozen_batch(f.root));
    let config = f.runtime.vault().load_config(f.root).unwrap().unwrap();
    assert!(!config.paused);
    assert_eq!(f.runtime.status().phase, ObjectStorePhase::Idle);
}

#[test]
fn cancel_stops_bounded_and_keeps_pending_work_for_next_round() {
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
    assert_eq!(f.runtime.cancel_round(f.budget), StopOutcome::TimedOut);
    f.store.release_publish();
    let WaitOutcome::Completed(interrupted) = f.runtime.wait(Duration::from_secs(5)) else {
        panic!("cancelled round did not settle");
    };
    assert_eq!(interrupted.outcome, RoundOutcome::Stale);
    assert!(f.has_frozen_batch(f.root));
    assert_eq!(f.runtime.status().saved_plays, 1);
    assert_eq!(f.runtime.status().active_round, None);

    let summary = f.sync_and_wait(ObjectStoreEvent::ManualSync);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(1));
    assert_eq!(f.store.publications(), 1);
    assert!(!f.has_frozen_batch(f.root));
    assert_eq!(f.runtime.status().saved_plays, 0);
}

#[test]
fn unbind_keeps_files_and_pending_work_without_auto_connecting() {
    let f = RuntimeFixture::new();
    std::fs::create_dir_all(f.library_path.join("media")).unwrap();
    let kept = f.library_path.join("media/kept.flac");
    std::fs::write(&kept, b"completed local file").unwrap();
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
    let context = f.transport.last_context().expect("round connected");
    assert!(context.check().is_ok());
    let outcome = f.runtime.unbind(f.budget).unwrap();
    assert!(!outcome.stopped, "a blocked transfer must time out");
    assert!(outcome.suspended);
    assert_eq!(
        context.check(),
        Err(StoreError::Cancelled),
        "late upload/download callbacks must be invalidated by unbind"
    );
    let config = f.runtime.vault().load_config(f.root).unwrap().unwrap();
    assert!(!config.enabled);
    assert!(!config.paused);
    assert_eq!(f.runtime.status().phase, ObjectStorePhase::Unbound);

    f.store.release_publish();
    let WaitOutcome::Completed(late) = f.runtime.wait(Duration::from_secs(5)) else {
        panic!("late callback did not settle");
    };
    assert_eq!(late.outcome, RoundOutcome::Stale);
    assert_eq!(f.runtime.status().phase, ObjectStorePhase::Unbound);
    assert_eq!(f.runtime.status().active_round, None);
    assert!(!f.binding_active(f.root));
    assert!(f.has_frozen_batch(f.root));
    assert!(f.has_pending_fact(f.root));
    assert_eq!(std::fs::read(&kept).unwrap(), b"completed local file");

    let connects = f.transport.connects();
    let publications = f.store.publications();
    for event in [
        ObjectStoreEvent::ManualSync,
        ObjectStoreEvent::ForegroundResumed,
        ObjectStoreEvent::Background,
        ObjectStoreEvent::Exit,
    ] {
        let outcome = f.runtime.notify(event);
        assert!(
            matches!(outcome, EventOutcome::Ignored(_)),
            "unbound event must be ignored: {event:?} -> {outcome:?}"
        );
    }
    assert_eq!(f.transport.connects(), connects);
    assert_eq!(f.store.publications(), publications);
}

#[test]
fn active_library_switch_invalidates_late_callbacks_and_new_library_state() {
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
    let context = f.transport.last_context().expect("round connected");
    assert!(context.check().is_ok());
    let old_root = f.root;
    let second = f.add_second_root();
    let second_head = f.library_head_sequence(second);
    f.runtime.active_library_changed();
    assert_eq!(
        context.check(),
        Err(StoreError::Cancelled),
        "late callbacks from the previous library must be invalidated"
    );
    f.store.release_publish();
    let WaitOutcome::Completed(late) = f.runtime.wait(Duration::from_secs(5)) else {
        panic!("late callback did not settle");
    };
    assert_eq!(late.outcome, RoundOutcome::Stale);
    assert_eq!(f.runtime.status().active_round, None);
    assert_eq!(f.runtime.status().phase, ObjectStorePhase::Unconfigured);
    assert!(f.has_frozen_batch(old_root));
    assert!(f.binding_active(old_root));
    assert!(f.object_store_facts(second).is_empty());
    assert_eq!(f.library_head_sequence(second), second_head);

    let connects = f.transport.connects();
    let publications = f.store.publications();
    assert_eq!(
        f.runtime.notify(ObjectStoreEvent::ForegroundResumed),
        EventOutcome::Ignored(IgnoreReason::Unconfigured)
    );
    assert_eq!(f.transport.connects(), connects);
    assert_eq!(f.store.publications(), publications);
}

#[test]
fn cloned_library_cannot_take_over_original_writer_or_upload() {
    let f = RuntimeFixture::new();
    f.save_plays(2);
    let summary = f.sync_and_wait(ObjectStoreEvent::ManualSync);
    assert!(matches!(summary.outcome, RoundOutcome::Synced { .. }));
    assert_eq!(f.latest_stats(), Some(2));
    assert_eq!(f.store.publications(), 1);

    let clone = f.add_cloned_root();
    f.runtime.vault().save_config(clone, &f.config).unwrap();
    f.runtime.active_library_changed();
    let connects = f.transport.connects();
    let summary = f.sync_and_wait(ObjectStoreEvent::ForegroundResumed);
    assert_eq!(summary.outcome, RoundOutcome::AuthorizationRequired);
    assert_eq!(
        f.transport.connects(),
        connects,
        "a clone must not open the original device transport"
    );
    assert_eq!(f.store.publications(), 1);
    assert_eq!(f.latest_stats(), Some(2));
    assert!(f.binding_active(clone));
    assert_eq!(
        f.runtime.status().phase,
        ObjectStorePhase::AuthorizationRequired
    );
}
