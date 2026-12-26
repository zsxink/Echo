//! T15. Fail at the locked read, create, exit and read-back boundaries.
use super::*;
use echo_core::application::object_store::maintenance::RepairStop;

#[test]
fn repeated_exit_failure_preserves_a_recoverable_session_unless_the_exit_is_proven() {
    for (fault, expected) in [
        (
            Fault::UnknownBefore,
            RepairStatus::Paused(RepairPause::Unconfirmed),
        ),
        (
            Fault::Denied,
            RepairStatus::Paused(RepairPause::PermissionDenied),
        ),
        (
            Fault::UnknownApplied,
            RepairStatus::Repaired { created: true },
        ),
    ] {
        let f = setup();
        let store = SwitchingStore::new(&f.store, vec![Fault::UnknownBefore, fault]);
        let repair = get_ready_controlled(&f, &store);
        let inspection = repair.inspect(&f.failure, Some(&source())).unwrap();
        let outcome = repair.confirm(&inspection, Some(&source())).unwrap();
        assert_eq!(outcome.status, expected);
        if let Some(session) = outcome.session {
            assert_eq!(current_head(&f.store).mode, Mode::Maintenance);
            assert_eq!(
                repair.resume(&session, Some(&source())).unwrap().status,
                RepairStatus::Repaired { created: false }
            );
        } else {
            assert!(outcome.exit.is_some());
        }
        assert_eq!(current_head(&f.store).mode, Mode::Normal);
    }
    for fault in [Fault::Protocol, Fault::Invalid] {
        let f = setup();
        let store = SwitchingStore::new(&f.store, vec![Fault::UnknownBefore, fault]);
        let repair = get_ready_controlled(&f, &store);
        let inspection = repair.inspect(&f.failure, Some(&source())).unwrap();
        assert!(repair.confirm(&inspection, Some(&source())).is_err());
        assert_eq!(current_head(&f.store).mode, Mode::Maintenance);
    }
}

#[derive(Clone, Copy)]
enum Failure {
    ReadDenied,
    ReadOffline,
    TargetDenied,
    TargetOffline,
    CreateDenied,
    CreateInvalid,
    CreateOffline,
    LostResponse,
    LostObject,
}

struct FailingContent<'a> {
    fixture: &'a Fixture,
    fault: Failure,
}

impl ContentStore for FailingContent<'_> {
    fn open(&self, resource: &Resource, start: Start<'_>) -> StoreResult<ContentStream> {
        let original = resource.key() == self.fixture.resource.key();
        match (self.fault, original) {
            (Failure::ReadDenied, true) | (Failure::TargetDenied, false) => Err(StoreError::Denied),
            (Failure::ReadOffline, true) | (Failure::TargetOffline, false) => {
                Err(StoreError::Unavailable)
            }
            _ => self.fixture.store.open(resource, start),
        }
    }
    fn create(&self, resource: &Resource, reader: &mut dyn Read) -> StoreResult<String> {
        match self.fault {
            Failure::CreateDenied => Err(StoreError::Denied),
            Failure::CreateInvalid => Err(StoreError::Invalid),
            Failure::CreateOffline => Err(StoreError::Incompatible),
            Failure::LostResponse => {
                self.fixture.store.create(resource, reader)?;
                Err(StoreError::Unknown)
            }
            Failure::LostObject => Ok("unverifiable".into()),
            _ => panic!("creation before both probes completed"),
        }
    }
}

#[test]
fn locked_probe_or_create_failure_never_switches_the_index_to_unverified_bytes() {
    for (fault, expected) in [
        (
            Failure::ReadDenied,
            RepairStatus::Pending(RepairPending::PermissionDenied),
        ),
        (
            Failure::ReadOffline,
            RepairStatus::Pending(RepairPending::RemoteUnavailable),
        ),
        (
            Failure::TargetDenied,
            RepairStatus::Paused(RepairPause::PermissionDenied),
        ),
        (
            Failure::TargetOffline,
            RepairStatus::Paused(RepairPause::CreateUncertain),
        ),
        (
            Failure::CreateDenied,
            RepairStatus::Paused(RepairPause::PermissionDenied),
        ),
        (
            Failure::CreateInvalid,
            RepairStatus::Pending(RepairPending::SourceMismatch),
        ),
        (
            Failure::LostResponse,
            RepairStatus::Repaired { created: false },
        ),
        (
            Failure::LostObject,
            RepairStatus::Paused(RepairPause::CreateUncertain),
        ),
    ] {
        let f = setup();
        get_ready(&f, &f.store);
        let content = FailingContent { fixture: &f, fault };
        let repair = repairer(&f, &content);
        let session = session_in(&f, Uuid::from_u128(987));
        lock(&f, &session);
        let outcome = repair.resume(&session, Some(&source())).unwrap();
        assert_eq!(outcome.status, expected);
        match expected {
            RepairStatus::Paused(_) => {
                assert_eq!(outcome.session.as_ref(), Some(&session));
                assert_eq!(current_head(&f.store).mode, Mode::Maintenance);
                repair.abandon(&session).unwrap();
            }
            RepairStatus::Pending(_) => assert!(outcome.exit.is_some()),
            RepairStatus::Repaired { .. } => {
                assert_eq!(outcome.resource.unwrap().key(), session.target_key);
            }
            _ => unreachable!(),
        }
        assert_eq!(current_head(&f.store).mode, Mode::Normal);
        assert!(!f
            .store
            .0
            .lock()
            .unwrap()
            .objects
            .contains_key(&session.previous_key));
    }
    let f = setup();
    get_ready(&f, &f.store);
    let content = FailingContent {
        fixture: &f,
        fault: Failure::CreateOffline,
    };
    let session = session_in(&f, Uuid::from_u128(988));
    lock(&f, &session);
    assert!(matches!(
        repairer(&f, &content).resume(&session, Some(&source())),
        Err(RepairError::Store(StoreError::Incompatible))
    ));
}

#[test]
fn recovery_rechecks_original_and_local_source_under_lock_before_creating_anything() {
    for status in [
        RepairStatus::ReusedExisting,
        RepairStatus::Pending(RepairPending::NoTrustedSource),
        RepairStatus::Pending(RepairPending::SourceMismatch),
    ] {
        let f = setup();
        let repair = repairer(&f, &f.store);
        let session = session_in(&f, Uuid::from_u128(987));
        lock(&f, &session);
        if status != RepairStatus::ReusedExisting {
            f.store
                .0
                .lock()
                .unwrap()
                .objects
                .remove(&session.previous_key);
            f.originals.remove(f.root, "fault.flac");
            if status == RepairStatus::Pending(RepairPending::SourceMismatch) {
                f.originals.put(f.root, "fault.flac", b"other");
            }
        }
        let outcome = repair.resume(&session, Some(&source())).unwrap();
        assert_eq!(outcome.status, status);
        assert!(outcome.exit.is_some());
        assert_eq!(current_head(&f.store).mode, Mode::Normal);
        assert!(!f
            .store
            .0
            .lock()
            .unwrap()
            .objects
            .contains_key(&session.target_key));
    }
}

#[test]
fn resume_after_index_switch_needs_verified_bytes_in_both_root_modes() {
    let f = setup();
    let repair = get_ready(&f, &f.store);
    let inspection = repair.inspect(&f.failure, Some(&source())).unwrap();
    let repaired = repair
        .confirm(&inspection, Some(&source()))
        .unwrap()
        .resource
        .unwrap();
    let session = session_in(&f, repaired.resource_space_id);
    let bytes = f
        .store
        .0
        .lock()
        .unwrap()
        .objects
        .remove(&session.target_key)
        .unwrap();
    assert_eq!(
        repair.resume(&session, None).unwrap().status,
        RepairStatus::Paused(RepairPause::CreateUncertain)
    );
    // Simulate a later maintenance lock after a further space rotation.
    let mut head = current_head(&f.store);
    head.resource_space_id = Uuid::new_v4();
    set_head(&f.store, head);
    lock(&f, &session);
    assert_eq!(
        repair.resume(&session, None).unwrap().status,
        RepairStatus::Paused(RepairPause::CreateUncertain)
    );
    f.store
        .0
        .lock()
        .unwrap()
        .objects
        .insert(session.target_key.clone(), bytes);
    let result = repair.resume(&session, None).unwrap();
    assert_eq!(result.status, RepairStatus::Repaired { created: false });
    assert_eq!(current_head(&f.store).mode, Mode::Normal);
}

#[test]
fn resume_after_an_index_removal_stops_without_uploading() {
    for locked in [false, true] {
        let f = setup();
        let mut head = current_head(&f.store);
        head.indexes.clear();
        set_head(&f.store, head);
        let session = session_in(&f, Uuid::from_u128(987));
        if locked {
            lock(&f, &session);
        }
        let repair = repairer(&f, &f.store);
        let outcome = repair.resume(&session, Some(&source())).unwrap();
        let reason = if locked {
            RepairStop::NotIndexed
        } else {
            RepairStop::ReferenceRevoked
        };
        assert_eq!(outcome.status, RepairStatus::Stopped(reason));
        assert!(!f
            .store
            .0
            .lock()
            .unwrap()
            .objects
            .contains_key(&session.target_key));
    }
}
