//! Repair must re-read the currently bound root after ambiguous CAS results.
use super::*;
use echo_core::application::object_store::maintenance::RepairStop;

#[derive(Clone, Copy)]
enum Intervention {
    Deny,
    RemoveIndex,
    Rollback,
    Incomplete,
    RevokeReference,
    ChangeGeneration,
    LoseResponse,
    Stale,
    OtherTask,
    Abandon,
    RestoreOld,
    LoseNewBytes,
    LoseRoot,
    PageOffline,
    FailReadback,
}

struct Contention<'a> {
    fixture: &'a Fixture,
    on_entry: bool,
    trigger: usize,
    attempts: std::sync::atomic::AtomicUsize,
    fault: Intervention,
}

impl VersionStore for Contention<'_> {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        if self.attempts.load(std::sync::atomic::Ordering::Relaxed) >= self.trigger {
            match self.fault {
                Intervention::LoseRoot => return Ok(None),
                Intervention::FailReadback => {
                    return Err(StoreError::Protocol(ProtocolError::Transition))
                }
                _ => {}
            }
        }
        self.fixture.store.head(known)
    }

    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String> {
        let store = &self.fixture.store;
        if (candidate.mode == Mode::Maintenance) != self.on_entry {
            return store.publish(condition, candidate);
        }
        let attempt = self
            .attempts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        if attempt < self.trigger {
            return Err(StoreError::Unknown);
        }
        let mut head = current_head(store);
        match self.fault {
            Intervention::RemoveIndex
            | Intervention::Rollback
            | Intervention::Incomplete
            | Intervention::RevokeReference => {
                if head.mode == Mode::Maintenance {
                    head = head.exit_maintenance().unwrap();
                }
                match self.fault {
                    Intervention::RemoveIndex => head.indexes.clear(),
                    Intervention::Rollback => head.version -= 1,
                    Intervention::Incomplete => head.mode = Mode::Initializing,
                    _ => head.indexes.retain(|index| {
                        index.kind != echo_core::domain::object_store::Kind::Playlist
                    }),
                }
                set_head(store, head);
                return Err(StoreError::Changed);
            }
            Intervention::Deny => return Err(StoreError::Denied),
            Intervention::Stale => return Err(StoreError::Changed),
            Intervention::LoseResponse => {
                store.publish(condition, candidate)?;
            }
            Intervention::ChangeGeneration => {
                head.library_id = Uuid::new_v4();
                set_head(store, head);
                return Err(StoreError::Changed);
            }
            Intervention::OtherTask => {
                if head.mode == Mode::Maintenance {
                    head = head.exit_maintenance().unwrap();
                }
                set_head(
                    store,
                    head.enter_maintenance(Uuid::new_v4(), MaintenancePurpose::Repair)
                        .unwrap(),
                );
            }
            Intervention::RestoreOld | Intervention::Abandon => {
                if matches!(self.fault, Intervention::RestoreOld) {
                    store
                        .0
                        .lock()
                        .unwrap()
                        .objects
                        .insert(self.fixture.resource.key(), b"repair-fault-audio".to_vec());
                }
                store.publish(condition, &head.exit_maintenance().unwrap())?;
            }
            Intervention::LoseNewBytes => {
                store.publish(condition, candidate)?;
                let mut replacement = self.fixture.resource.clone();
                replacement.resource_space_id = candidate.resource_space_id;
                assert!(store
                    .0
                    .lock()
                    .unwrap()
                    .objects
                    .remove(&replacement.key())
                    .is_some());
            }
            Intervention::LoseRoot | Intervention::FailReadback | Intervention::PageOffline => {}
        }
        Err(StoreError::Unknown)
    }

    fn page(&self, reference: &PageRef) -> StoreResult<Vec<u8>> {
        if matches!(self.fault, Intervention::PageOffline) {
            return Err(StoreError::Unavailable);
        }
        self.fixture.store.page(reference)
    }

    fn create_page(&self, reference: &PageRef, bytes: &[u8]) -> StoreResult<()> {
        self.fixture.store.create_page(reference, bytes)
    }
}

fn attempt(
    on_entry: bool,
    trigger: usize,
    fault: Intervention,
) -> Result<RepairStatus, RepairError> {
    let f = setup_resource(matches!(fault, Intervention::RevokeReference));
    let store = Contention {
        fixture: &f,
        on_entry,
        trigger,
        attempts: std::sync::atomic::AtomicUsize::new(0),
        fault,
    };
    let repair = Repair {
        version: &store,
        ..get_ready(&f, &f.store)
    };
    let inspection = repair.inspect(&f.failure, Some(&source())).unwrap();
    let outcome = repair.confirm(&inspection, Some(&source()));
    assert!(store.attempts.load(std::sync::atomic::Ordering::Relaxed) >= trigger);
    if on_entry && !matches!(fault, Intervention::LoseResponse) {
        assert!(!f
            .store
            .0
            .lock()
            .unwrap()
            .objects
            .values()
            .any(|payload| payload == b"repair-fault-audio"));
    }
    outcome.map(|result| result.status)
}

#[test]
fn competing_lock_never_grants_a_repairer_upload_permissions() {
    assert!(matches!(
        attempt(true, 1, Intervention::Stale),
        Err(RepairError::StaleRoot)
    ));
    assert!(matches!(
        attempt(true, 1, Intervention::Deny),
        Err(RepairError::Store(StoreError::Denied))
    ));
    assert!(matches!(
        attempt(true, 1, Intervention::ChangeGeneration),
        Err(RepairError::GenerationChanged)
    ));
    assert_eq!(
        attempt(true, 1, Intervention::OtherTask).unwrap(),
        RepairStatus::Stopped(RepairStop::MaintenanceActive)
    );
    assert_eq!(
        attempt(true, 1, Intervention::LoseResponse).unwrap(),
        RepairStatus::Repaired { created: true }
    );
}

#[test]
fn exit_reconciliation_requires_the_referenced_original_after_either_attempt() {
    for trigger in [1, 2] {
        for (fault, expected) in [
            (
                Intervention::OtherTask,
                RepairStatus::Paused(RepairPause::LostMaintenance),
            ),
            (
                Intervention::Abandon,
                RepairStatus::Paused(RepairPause::LostMaintenance),
            ),
            (Intervention::RestoreOld, RepairStatus::ReusedExisting),
            (
                Intervention::LoseNewBytes,
                RepairStatus::Paused(RepairPause::CreateUncertain),
            ),
            (
                Intervention::LoseRoot,
                RepairStatus::Paused(RepairPause::Unconfirmed),
            ),
        ] {
            assert_eq!(attempt(false, trigger, fault).unwrap(), expected);
        }
        assert!(matches!(
            attempt(false, trigger, Intervention::ChangeGeneration),
            Err(RepairError::GenerationChanged)
        ));
        assert!(matches!(
            attempt(false, trigger, Intervention::FailReadback),
            Err(RepairError::Protocol(ProtocolError::Transition))
        ));
    }
}

#[test]
fn races_at_entry_and_exit_cannot_revive_a_revoked_original() {
    for on_entry in [true, false] {
        let expected = if on_entry {
            RepairStop::NotIndexed
        } else {
            RepairStop::ReferenceRevoked
        };
        assert_eq!(
            attempt(on_entry, 1, Intervention::RemoveIndex).unwrap(),
            RepairStatus::Stopped(expected)
        );
        assert_eq!(
            attempt(on_entry, 1, Intervention::RevokeReference).unwrap(),
            RepairStatus::Stopped(RepairStop::ReferenceRevoked)
        );
    }
    assert_eq!(
        attempt(true, 1, Intervention::Rollback).unwrap(),
        RepairStatus::Pending(RepairPending::VersionUnknown)
    );
    assert!(matches!(
        attempt(true, 1, Intervention::Incomplete),
        Err(RepairError::NotNormal)
    ));
}

#[test]
fn revoked_originals_cannot_be_repaired_by_resuming_an_old_session() {
    for (locked, rotated) in [(false, false), (true, false), (true, true)] {
        let f = setup_resource(true);
        let repair = get_ready(&f, &f.store);
        let space = if rotated {
            let inspection = repair.inspect(&f.failure, Some(&source())).unwrap();
            repair
                .confirm(&inspection, Some(&source()))
                .unwrap()
                .resource
                .unwrap()
                .resource_space_id
        } else {
            Uuid::new_v4()
        };
        let session = session_in(&f, space);
        let mut head = current_head(&f.store);
        head.indexes
            .retain(|index| index.kind != echo_core::domain::object_store::Kind::Playlist);
        head.resource_space_id = Uuid::new_v4();
        set_head(&f.store, head);
        if locked {
            lock(&f, &session);
        }
        let outcome = repair.resume(&session, Some(&source())).unwrap();
        assert_eq!(
            outcome.status,
            RepairStatus::Stopped(RepairStop::ReferenceRevoked)
        );
        assert_eq!(outcome.exit.is_some(), locked);
        assert_eq!(current_head(&f.store).mode, Mode::Normal);
    }
}

struct VanishingSource<'a> {
    source: &'a Origins,
    opens: std::sync::atomic::AtomicUsize,
}

impl LocalOriginalSource for VanishingSource<'_> {
    fn open(
        &self,
        root: LibraryRootId,
        path: &LibraryRelativePath,
    ) -> Result<Option<Box<dyn Read + Send>>, echo_core::error::Error> {
        if self
            .opens
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            > 0
        {
            return Ok(None);
        }
        self.source.open(root, path)
    }
}

#[test]
fn disappearing_upload_source_releases_the_lock_without_creating_a_replacement() {
    let f = setup();
    let source_port = VanishingSource {
        source: &f.originals,
        opens: std::sync::atomic::AtomicUsize::new(0),
    };
    let repair = Repair {
        originals: &source_port,
        ..get_ready(&f, &f.store)
    };
    let session = session_in(&f, Uuid::new_v4());
    lock(&f, &session);
    let outcome = repair.resume(&session, Some(&source())).unwrap();
    assert_eq!(
        outcome.status,
        RepairStatus::Pending(RepairPending::SourceUnavailable)
    );
    assert!(outcome.exit.is_some());
    assert!(!f
        .store
        .0
        .lock()
        .unwrap()
        .objects
        .contains_key(&session.target_key));
}

#[test]
fn unavailable_or_invalid_index_recovery_does_not_publish_or_guess() {
    let f = setup();
    let repair = get_ready(&f, &f.store);
    let session = session_in(&f, Uuid::new_v4());
    let page = current_head(&f.store).indexes[0].page.clone();
    let offline = Contention {
        fixture: &f,
        on_entry: false,
        trigger: 1,
        attempts: std::sync::atomic::AtomicUsize::new(0),
        fault: Intervention::PageOffline,
    };
    let outcome = Repair {
        version: &offline,
        ..repair
    }
    .resume(&session, None)
    .unwrap();
    assert_eq!(
        outcome.status,
        RepairStatus::Paused(RepairPause::Unconfirmed)
    );
    assert_eq!(outcome.session.as_ref(), Some(&session));
    f.store
        .0
        .lock()
        .unwrap()
        .objects
        .insert(page.key, b"wrong bytes".to_vec());
    assert!(matches!(
        repair.resume(&session, None),
        Err(RepairError::Protocol(_))
    ));
}
