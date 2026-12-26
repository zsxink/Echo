//! Hold the version and maintenance views together during simulated races.
use super::*;
use echo_core::application::ports::object_store::maintenance::MultipartUpload;
use echo_core::application::ports::object_store::{Condition, StoreResult};
use echo_core::domain::object_store::{Head, PageRef};

#[derive(Clone, Copy)]
enum Fault {
    Upload,
    ChangeToken,
    Exit(StoreError),
    ExitApplied,
    ExitGeneration,
}

struct Version<'a> {
    remote: &'a FakeMaintenance<'a>,
    fault: Fault,
    key: String,
}

impl VersionStore for Version<'_> {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        let result = self.remote.memory.head(known)?;
        if result
            .as_ref()
            .is_some_and(|s| s.head.mode == Mode::Maintenance)
        {
            match self.fault {
                Fault::Upload => self.remote.set_uploads(vec![MultipartUpload {
                    key: self.key.clone(),
                    upload_id: "late".to_owned(),
                    initiated_epoch_secs: Some(999),
                }]),
                Fault::ChangeToken => self
                    .remote
                    .state
                    .lock()
                    .unwrap()
                    .extra
                    .get_mut(&self.key)
                    .unwrap()
                    .token
                    .push_str("-changed"),
                _ => {}
            }
        }
        Ok(result)
    }

    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String> {
        let store = self.remote.memory;
        if candidate.mode == Mode::Normal {
            match self.fault {
                Fault::Exit(error) => return Err(error),
                Fault::ExitGeneration => {
                    store
                        .0
                        .lock()
                        .unwrap()
                        .head
                        .as_mut()
                        .unwrap()
                        .head
                        .library_id = Uuid::new_v4();
                    return Err(StoreError::Changed);
                }
                Fault::ExitApplied => {
                    store.publish(condition, candidate)?;
                    return Err(StoreError::Unknown);
                }
                _ => {}
            }
        }
        store.publish(condition, candidate)
    }
    fn page(&self, reference: &PageRef) -> StoreResult<Vec<u8>> {
        self.remote.memory.page(reference)
    }
    fn create_page(&self, reference: &PageRef, bytes: &[u8]) -> StoreResult<()> {
        self.remote.memory.create_page(reference, bytes)
    }
}

#[test]
fn changes_after_inventory_retain_the_whole_unissued_batch() {
    for (fault, expected) in [
        (Fault::Upload, StopReason::ProtectionChanged),
        (Fault::ChangeToken, StopReason::ProtectionChanged),
    ] {
        let (store, _) = fresh_store();
        let fake = FakeMaintenance::new(&store);
        let key = orphan(&store, &fake);
        let version = Version {
            remote: &fake,
            fault,
            key: key.clone(),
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
        assert_eq!(report.stop, expected);
        assert_eq!(report.remaining, preview.candidates);
        assert!(report.issued.is_empty());
        assert!(fake.deleted().is_empty());
        assert!(!report.released);
    }
}

#[test]
fn exit_ambiguity_is_not_a_reason_to_repeat_the_delete() {
    for (fault, expected) in [
        (Fault::ExitApplied, StopReason::Completed),
        (Fault::ExitGeneration, StopReason::GenerationChanged),
        (Fault::Exit(StoreError::Changed), StopReason::RootChanged),
        (Fault::Exit(StoreError::Unknown), StopReason::Unknown),
        (Fault::Exit(StoreError::Denied), StopReason::Denied),
        (Fault::Exit(StoreError::Missing), StopReason::Missing),
    ] {
        let (store, _) = fresh_store();
        let fake = FakeMaintenance::new(&store);
        let version = Version {
            remote: &fake,
            fault,
            key: orphan(&store, &fake),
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
        assert_eq!(report.stop, expected);
        assert_eq!(report.exit.is_some(), expected == StopReason::Completed);
        assert_eq!(report.issued.len(), 1);
        assert_eq!(fake.deleted().len(), 1);
        assert!(report.remaining.is_empty());
    }
}
