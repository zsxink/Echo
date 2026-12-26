//! Cleanup preflight, lock and stale-root interleavings.
use super::*;
use echo_core::application::object_store::maintenance::{
    acquire_lock, recover_latest, MaintenanceError,
};
use echo_core::application::ports::object_store::{Condition, StoreResult};
use echo_core::domain::object_store::{Head, PageRef};

#[test]
fn lock_entry_and_exit_reconcile_lost_responses_without_stealing_existing_tasks() {
    let (store, catalog) = fresh_store();
    let expected = catalog.snapshot();
    let task = Uuid::new_v4();
    store.0.lock().unwrap().lose_response = true;
    let locked = acquire_lock(&store, expected, task, MaintenancePurpose::Cleanup).unwrap();
    assert_eq!(locked.task_id, task);
    assert!(matches!(
        acquire_lock(
            &store,
            &locked.snapshot(),
            Uuid::new_v4(),
            MaintenancePurpose::Cleanup
        ),
        Err(MaintenanceError::RecoveryRequired)
    ));
    assert!(matches!(
        acquire_lock(
            &store,
            expected,
            Uuid::new_v4(),
            MaintenancePurpose::Cleanup
        ),
        Err(MaintenanceError::StaleRoot)
    ));
    store.0.lock().unwrap().lose_response = true;
    let exit = recover_latest(&store).unwrap();
    assert_eq!(exit.task_id, task);
    assert_ne!(exit.resource_space_id, locked.head.resource_space_id);
    let mut other = expected.clone();
    other.head.generation += 1;
    assert!(matches!(
        acquire_lock(&store, &other, task, MaintenancePurpose::Repair),
        Err(MaintenanceError::GenerationChanged)
    ));
    other.head.mode = Mode::Initializing;
    assert!(matches!(
        acquire_lock(&store, &other, task, MaintenancePurpose::Repair),
        Err(MaintenanceError::Invalid { .. })
    ));
}

#[test]
fn incomplete_or_different_inventory_after_approval_releases_the_lock_without_deletes() {
    for scenario in 0..3 {
        let (store, _) = fresh_store();
        let fake = FakeMaintenance::new(&store);
        let key = orphan(&store, &fake);
        let options = CleanupOptions::new(1_000);
        let cleanup = Cleanup {
            version: &store,
            store: &fake,
            options: &options,
        };
        let preview = cleanup.preview().unwrap();
        match scenario {
            0 => fake.fail_list(StoreError::Denied),
            1 => fake.hide(&key),
            _ => {
                let mut meta = fake.object(&key).unwrap();
                meta.token = "replaced".into();
                fake.put_object(meta);
            }
        }
        let error = cleanup
            .confirm(&preview, &CleanupSelection::AllReclaimable)
            .unwrap_err();
        if scenario == 0 {
            assert!(matches!(
                error,
                MaintenanceError::Preflight {
                    lock_released: true,
                    ..
                }
            ));
        } else {
            assert!(matches!(error, MaintenanceError::StaleSelection));
        }
        assert!(fake.deleted().is_empty());
        assert_eq!(store.head(None).unwrap().unwrap().head.mode, Mode::Normal);
    }
}

#[test]
fn failed_object_recheck_before_a_batch_keeps_every_unissued_candidate() {
    for (error, stop) in [
        (StoreError::Denied, StopReason::Denied),
        (StoreError::Missing, StopReason::Missing),
        (StoreError::Changed, StopReason::Changed),
        (StoreError::Unknown, StopReason::Unknown),
        (StoreError::Incompatible, StopReason::Unsupported),
    ] {
        let (store, _) = fresh_store();
        let fake = FakeMaintenance::new(&store);
        let key = orphan(&store, &fake);
        fake.put("probe/other", b"body", Some(100));
        let options = CleanupOptions::new(1_000).with_batch_size(2);
        let cleanup = Cleanup {
            version: &store,
            store: &fake,
            options: &options,
        };
        let preview = cleanup.preview().unwrap();
        fake.fail_head(&key, error);
        let report = cleanup
            .confirm(&preview, &CleanupSelection::AllReclaimable)
            .unwrap();
        assert_eq!(report.stop, stop);
        assert_eq!(report.remaining.len(), 2);
        assert!(report.issued.is_empty());
        assert!(report.recovery_required);
        assert!(fake.deleted().is_empty());
    }
}

#[derive(Clone, Copy)]
enum Race {
    Root,
    Generation,
    Denied,
    Lost,
}
struct Racing<'a> {
    inner: &'a memory::MemoryStore,
    race: Race,
    during_exit: bool,
}
impl VersionStore for Racing<'_> {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        let mut result = self.inner.head(known)?;
        if let Some(current) = result
            .as_mut()
            .filter(|current| current.head.mode == Mode::Maintenance)
        {
            match self.race {
                Race::Root => current.token.push('x'),
                Race::Generation => current.head.generation += 1,
                Race::Denied => return Err(StoreError::Denied),
                Race::Lost => return Err(StoreError::Unknown),
            }
        }
        Ok(result)
    }
    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String> {
        if self.during_exit && candidate.mode == Mode::Normal {
            return Err(match self.race {
                Race::Root | Race::Generation => StoreError::Changed,
                Race::Denied => StoreError::Denied,
                Race::Lost => StoreError::Unavailable,
            });
        }
        self.inner.publish(condition, candidate)
    }
    fn page(&self, reference: &PageRef) -> StoreResult<Vec<u8>> {
        self.inner.page(reference)
    }
    fn create_page(&self, reference: &PageRef, bytes: &[u8]) -> StoreResult<()> {
        self.inner.create_page(reference, bytes)
    }
}

#[test]
fn root_loss_before_delete_and_at_exit_never_reports_completion() {
    for (race, stop) in [
        (Race::Root, StopReason::RootChanged),
        (Race::Generation, StopReason::GenerationChanged),
        (Race::Denied, StopReason::Denied),
        (Race::Lost, StopReason::Unknown),
    ] {
        for during_exit in [true, false] {
            let (store, _) = fresh_store();
            let fake = FakeMaintenance::new(&store);
            if !during_exit {
                orphan(&store, &fake);
            }
            let version = Racing {
                inner: &store,
                race,
                during_exit,
            };
            let options = CleanupOptions::new(1000);
            let cleanup = Cleanup {
                version: &version,
                store: &fake,
                options: &options,
            };
            let preview = cleanup.preview().unwrap();
            let report = cleanup
                .confirm(&preview, &CleanupSelection::AllReclaimable)
                .unwrap();
            assert_eq!(report.stop, stop);
            assert_eq!(report.root_changed, stop == StopReason::RootChanged);
            assert_eq!(
                report.generation_changed,
                stop == StopReason::GenerationChanged
            );
            assert_eq!(report.remaining.len(), usize::from(!during_exit));
            assert!(report.issued.is_empty());
            assert!(!report.released);
        }
    }
}
