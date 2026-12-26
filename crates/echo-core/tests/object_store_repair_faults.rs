//! Repair reconciliation, resume and abandonment fault paths.
#![allow(clippy::too_many_lines)]

#[path = "support/object_store.rs"]
mod memory;
#[path = "support/object_store_maintenance.rs"]
mod support;

use echo_core::application::object_store::maintenance::{
    acquire_lock, Repair, RepairAction, RepairError, RepairFailure, RepairPause, RepairPending,
    RepairSession, RepairSource, RepairStatus,
};
use echo_core::application::ports::object_store::{
    Condition, ContentStore, ContentStream, LocalOriginalSource, Snapshot, Start, StoreError,
    StoreResult, VersionStore,
};
use echo_core::domain::library::LibraryRelativePath;
use echo_core::domain::object_store::{
    Digest, Head, Maintenance, MaintenancePurpose, Mode, PageRef, ProtocolError, Record, Resource,
    ResourceKind,
};
use echo_core::{LibraryRootId, RelativeMediaPath};
use std::collections::{BTreeMap, VecDeque};
use std::io::{Cursor, Read};
use std::sync::Mutex;
use support::{fresh_store, publish};
use uuid::Uuid;

struct Origins {
    files: Mutex<BTreeMap<(String, String), Vec<u8>>>,
}

impl Origins {
    const fn new() -> Self {
        Self {
            files: Mutex::new(BTreeMap::new()),
        }
    }
    fn put(&self, root: LibraryRootId, path: &str, bytes: &[u8]) {
        self.files
            .lock()
            .unwrap()
            .insert((root.as_uuid().to_string(), path.into()), bytes.to_vec());
    }
    fn remove(&self, root: LibraryRootId, path: &str) {
        self.files
            .lock()
            .unwrap()
            .remove(&(root.as_uuid().to_string(), path.into()));
    }
}

impl LocalOriginalSource for Origins {
    fn open(
        &self,
        root: LibraryRootId,
        path: &LibraryRelativePath,
    ) -> Result<Option<Box<dyn Read + Send>>, echo_core::error::Error> {
        Ok(self
            .files
            .lock()
            .unwrap()
            .get(&(root.as_uuid().to_string(), path.as_str().into()))
            .cloned()
            .map(|bytes| Box::new(Cursor::new(bytes)) as Box<dyn Read + Send>))
    }
}

#[derive(Clone, Copy)]
enum Fault {
    UnknownApplied,
    UnknownBefore,
    ChangedBefore,
    MissingBefore,
    Denied,
    Protocol,
    Invalid,
}

struct SwitchingStore<'a> {
    inner: &'a memory::MemoryStore,
    faults: Mutex<VecDeque<Fault>>,
}

impl<'a> SwitchingStore<'a> {
    fn new(inner: &'a memory::MemoryStore, faults: Vec<Fault>) -> Self {
        Self {
            inner,
            faults: Mutex::new(faults.into()),
        }
    }
}

impl VersionStore for SwitchingStore<'_> {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        self.inner.head(known)
    }

    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String> {
        let fault = if candidate.mode == Mode::Normal && candidate.maintenance.is_none() {
            self.faults.lock().unwrap().pop_front()
        } else {
            None
        };
        match fault {
            None => self.inner.publish(condition, candidate),
            Some(Fault::UnknownApplied) => {
                let _ = self.inner.publish(condition, candidate);
                Err(StoreError::Unknown)
            }
            Some(Fault::UnknownBefore) => Err(StoreError::Unknown),
            Some(Fault::ChangedBefore) => Err(StoreError::Changed),
            Some(Fault::MissingBefore) => Err(StoreError::Missing),
            Some(Fault::Denied) => Err(StoreError::Denied),
            Some(Fault::Protocol) => Err(StoreError::Protocol(ProtocolError::Transition)),
            Some(Fault::Invalid) => Err(StoreError::Invalid),
        }
    }

    fn page(&self, reference: &PageRef) -> StoreResult<Vec<u8>> {
        self.inner.page(reference)
    }

    fn create_page(&self, reference: &PageRef, bytes: &[u8]) -> StoreResult<()> {
        self.inner.create_page(reference, bytes)
    }
}

impl ContentStore for SwitchingStore<'_> {
    fn open(&self, resource: &Resource, start: Start<'_>) -> StoreResult<ContentStream> {
        self.inner.open(resource, start)
    }

    fn create(&self, resource: &Resource, reader: &mut dyn Read) -> StoreResult<String> {
        self.inner.create(resource, reader)
    }
}

enum CreateMode {
    FailAfterDelete,
    Pass,
}

struct ScriptedContent<'a> {
    inner: &'a memory::MemoryStore,
    modes: Mutex<VecDeque<CreateMode>>,
}

impl<'a> ScriptedContent<'a> {
    fn new(inner: &'a memory::MemoryStore, modes: Vec<CreateMode>) -> Self {
        Self {
            inner,
            modes: Mutex::new(modes.into()),
        }
    }
}

impl ContentStore for ScriptedContent<'_> {
    fn open(&self, resource: &Resource, start: Start<'_>) -> StoreResult<ContentStream> {
        self.inner.open(resource, start)
    }

    fn create(&self, resource: &Resource, reader: &mut dyn Read) -> StoreResult<String> {
        let mode = self.modes.lock().unwrap().pop_front();
        match mode {
            Some(CreateMode::FailAfterDelete) => {
                self.inner.create(resource, reader)?;
                self.inner.0.lock().unwrap().objects.remove(&resource.key());
                Err(StoreError::Unknown)
            }
            Some(CreateMode::Pass) | None => self.inner.create(resource, reader),
        }
    }
}

struct Fixture {
    store: memory::MemoryStore,
    originals: Origins,
    root: LibraryRootId,
    resource: Resource,
    failure: RepairFailure,
}

fn setup() -> Fixture {
    setup_resource(false)
}

fn setup_resource(cover: bool) -> Fixture {
    let (store, _) = fresh_store();
    let space = store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .resource_space_id;
    let bytes = b"repair-fault-audio";
    let mut resource = Resource {
        digest: Digest::of(bytes),
        byte_len: bytes.len() as u64,
        resource_space_id: space,
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![Uuid::from_u128(0x70)],
    };
    let reference = if cover {
        resource.kind = ResourceKind::Image;
        resource.mime = "image/png".into();
        resource.songs.clear();
        Record::Playlist {
            playlist_id: Uuid::from_u128(0x70),
            name: "list".into(),
            created_at: None,
            cover: Some(resource.digest),
        }
    } else {
        Record::Song {
            song_id: Uuid::from_u128(0x70),
            audio: resource.digest,
            path: RelativeMediaPath::new("fault.flac").unwrap(),
            added_at: 1,
            title: None,
            artist: None,
            album: None,
            lyrics: None,
            cover: None,
        }
    };
    store
        .0
        .lock()
        .unwrap()
        .objects
        .insert(resource.key(), bytes.to_vec());
    let catalog = publish(
        &store,
        vec![
            reference,
            Record::Resource {
                resource: resource.clone(),
            },
        ],
    );
    let head = catalog.snapshot().head.clone();
    let failure = RepairFailure::for_resource(
        head.library_id,
        head.generation,
        head.version,
        &resource,
        echo_core::domain::object_store::repair::RepairReason::Missing,
    )
    .unwrap();
    let root = LibraryRootId::from_uuid(Uuid::from_u128(1));
    let originals = Origins::new();
    originals.put(root, "fault.flac", bytes);
    Fixture {
        store,
        originals,
        root,
        resource,
        failure,
    }
}

fn source() -> RepairSource {
    RepairSource {
        path: LibraryRelativePath::new("fault.flac").unwrap(),
    }
}

fn repairer<'a>(fixture: &'a Fixture, content: &'a dyn ContentStore) -> Repair<'a> {
    Repair {
        version: &fixture.store,
        content,
        originals: &fixture.originals,
        root: fixture.root,
    }
}

fn controlled<'a>(fixture: &'a Fixture, store: &'a SwitchingStore<'a>) -> Repair<'a> {
    Repair {
        version: store,
        content: store,
        originals: &fixture.originals,
        root: fixture.root,
    }
}

fn get_ready_controlled<'a>(fixture: &'a Fixture, store: &'a SwitchingStore<'a>) -> Repair<'a> {
    fixture
        .store
        .0
        .lock()
        .unwrap()
        .objects
        .remove(&fixture.resource.key());
    let repair = controlled(fixture, store);
    let inspection = repair.inspect(&fixture.failure, Some(&source())).unwrap();
    assert_eq!(inspection.action, RepairAction::Repair);
    repair
}

fn set_head(store: &memory::MemoryStore, head: Head) {
    store.0.lock().unwrap().head = Some(Snapshot {
        head,
        token: "test-token".into(),
    });
}

fn current_head(store: &memory::MemoryStore) -> Head {
    store.0.lock().unwrap().head.as_ref().unwrap().head.clone()
}

fn get_ready<'a>(fixture: &'a Fixture, content: &'a dyn ContentStore) -> Repair<'a> {
    fixture
        .store
        .0
        .lock()
        .unwrap()
        .objects
        .remove(&fixture.resource.key());
    let repair = repairer(fixture, content);
    let inspection = repair.inspect(&fixture.failure, Some(&source())).unwrap();
    assert_eq!(inspection.action, RepairAction::Repair);
    repair
}

fn lock(f: &Fixture, session: &RepairSession) {
    let initial = f.store.head(None).unwrap().unwrap();
    acquire_lock(
        &f.store,
        &initial,
        session.task_id,
        MaintenancePurpose::Repair,
    )
    .unwrap();
}

fn session_in(fixture: &Fixture, resource_space_id: Uuid) -> RepairSession {
    let mut target = fixture.resource.clone();
    target.resource_space_id = resource_space_id;
    session_for(fixture, resource_space_id, &target)
}

fn session_for(fixture: &Fixture, resource_space_id: Uuid, target: &Resource) -> RepairSession {
    RepairSession {
        task_id: Uuid::new_v4(),
        failure: fixture.failure.clone(),
        resource_space_id,
        previous_key: fixture.failure.physical_key.clone(),
        target_key: target.key(),
    }
}

#[test]
fn confirm_reconciles_unknown_publish_after_apply() {
    let fixture = setup();
    let store = SwitchingStore::new(&fixture.store, vec![Fault::UnknownApplied]);
    let repair = get_ready_controlled(&fixture, &store);
    let outcome = repair
        .confirm(
            &repair.inspect(&fixture.failure, Some(&source())).unwrap(),
            Some(&source()),
        )
        .unwrap();
    assert!(matches!(
        outcome.status,
        RepairStatus::Repaired { created: true }
    ));
    assert_eq!(current_head(&fixture.store).mode, Mode::Normal);
}

#[test]
fn confirm_retries_ambiguous_publish_under_the_same_lock() {
    for fault in [
        Fault::UnknownBefore,
        Fault::ChangedBefore,
        Fault::MissingBefore,
    ] {
        let fixture = setup();
        let store = SwitchingStore::new(&fixture.store, vec![fault]);
        let repair = get_ready_controlled(&fixture, &store);
        let outcome = repair
            .confirm(
                &repair.inspect(&fixture.failure, Some(&source())).unwrap(),
                Some(&source()),
            )
            .unwrap();
        assert!(matches!(
            outcome.status,
            RepairStatus::Repaired { created: true }
        ));
    }
}

#[test]
fn confirm_denied_publish_pauses_then_resume_finishes() {
    let fixture = setup();
    let store = SwitchingStore::new(&fixture.store, vec![Fault::Denied]);
    let repair = get_ready_controlled(&fixture, &store);
    let outcome = repair
        .confirm(
            &repair.inspect(&fixture.failure, Some(&source())).unwrap(),
            Some(&source()),
        )
        .unwrap();
    assert_eq!(
        outcome.status,
        RepairStatus::Paused(RepairPause::PermissionDenied)
    );
    let session = outcome.session.expect("session");
    let resumed = repair.resume(&session, Some(&source())).unwrap();
    assert!(matches!(
        resumed.status,
        RepairStatus::Repaired { created: false }
    ));
}

#[test]
fn confirm_publish_protocol_and_invalid_fail_closed() {
    let fixture = setup();
    let store = SwitchingStore::new(&fixture.store, vec![Fault::Protocol]);
    let repair = get_ready_controlled(&fixture, &store);
    let inspection = repair.inspect(&fixture.failure, Some(&source())).unwrap();
    assert!(matches!(
        repair.confirm(&inspection, Some(&source())),
        Err(RepairError::Protocol(_))
    ));

    let fixture = setup();
    let store = SwitchingStore::new(&fixture.store, vec![Fault::Invalid]);
    let repair = get_ready_controlled(&fixture, &store);
    let inspection = repair.inspect(&fixture.failure, Some(&source())).unwrap();
    assert!(matches!(
        repair.confirm(&inspection, Some(&source())),
        Err(RepairError::Store(StoreError::Invalid))
    ));
}

#[test]
fn create_uncertain_then_resume_repairs() {
    let fixture = setup();
    let store = ScriptedContent::new(
        &fixture.store,
        vec![CreateMode::FailAfterDelete, CreateMode::Pass],
    );
    let repair = get_ready(&fixture, &store);
    let outcome = repair
        .confirm(
            &repair.inspect(&fixture.failure, Some(&source())).unwrap(),
            Some(&source()),
        )
        .unwrap();
    assert_eq!(
        outcome.status,
        RepairStatus::Paused(RepairPause::CreateUncertain)
    );
    let session = outcome.session.expect("session");
    let resumed = repair.resume(&session, Some(&source())).unwrap();
    assert!(matches!(
        resumed.status,
        RepairStatus::Repaired { created: true }
    ));
}

#[test]
fn resume_after_effective_repair_reports_created_false() {
    let fixture = setup();
    let repair = get_ready(&fixture, &fixture.store);
    let outcome = repair
        .confirm(
            &repair.inspect(&fixture.failure, Some(&source())).unwrap(),
            Some(&source()),
        )
        .unwrap();
    let repaired = outcome.resource.expect("resource");
    let session = session_for(&fixture, repaired.resource_space_id, &repaired);
    let resumed = repair.resume(&session, Some(&source())).unwrap();
    assert!(matches!(
        resumed.status,
        RepairStatus::Repaired { created: false }
    ));
}

#[test]
fn resume_does_not_recreate_a_missing_old_space_object() {
    let fixture = setup();
    let old = fixture.store.0.lock().unwrap().head.clone().unwrap();
    let repair = get_ready(&fixture, &fixture.store);
    let outcome = repair
        .confirm(
            &repair.inspect(&fixture.failure, Some(&source())).unwrap(),
            Some(&source()),
        )
        .unwrap();
    let repaired = outcome.resource.expect("resource");
    set_head(&fixture.store, old.head);
    let session = session_for(&fixture, repaired.resource_space_id, &repaired);
    let resumed = repair.resume(&session, Some(&source())).unwrap();
    assert_eq!(
        resumed.status,
        RepairStatus::Paused(RepairPause::LostMaintenance)
    );
}

#[test]
fn resume_reuses_a_present_old_space_object() {
    let fixture = setup();
    let bytes = b"repair-fault-audio";
    let old = fixture.store.0.lock().unwrap().head.clone().unwrap();
    let repair = get_ready(&fixture, &fixture.store);
    let outcome = repair
        .confirm(
            &repair.inspect(&fixture.failure, Some(&source())).unwrap(),
            Some(&source()),
        )
        .unwrap();
    let repaired = outcome.resource.expect("resource");
    fixture
        .store
        .0
        .lock()
        .unwrap()
        .objects
        .insert(fixture.resource.key(), bytes.to_vec());
    set_head(&fixture.store, old.head);
    let session = session_for(&fixture, repaired.resource_space_id, &repaired);
    let resumed = repair.resume(&session, Some(&source())).unwrap();
    assert_eq!(resumed.status, RepairStatus::ReusedExisting);
}

#[test]
fn resume_and_abandon_reject_changed_generation_and_other_tasks() {
    let fixture = setup();
    let repair = repairer(&fixture, &fixture.store);
    let session = session_in(&fixture, Uuid::from_u128(0x80));

    let mut changed = current_head(&fixture.store);
    changed.generation = changed.generation.wrapping_add(1);
    set_head(&fixture.store, changed);
    assert!(matches!(
        repair.resume(&session, None),
        Err(RepairError::GenerationChanged)
    ));
    assert!(matches!(
        repair.abandon(&session),
        Err(RepairError::GenerationChanged)
    ));

    let fixture = setup();
    let repair = repairer(&fixture, &fixture.store);
    let session = session_in(&fixture, Uuid::from_u128(0x81));
    let mut other = current_head(&fixture.store);
    other.mode = Mode::Maintenance;
    other.maintenance = Some(Maintenance {
        task_id: Uuid::from_u128(0x999),
        purpose: MaintenancePurpose::Repair,
    });
    set_head(&fixture.store, other);
    assert_eq!(
        repair.resume(&session, None).unwrap().status,
        RepairStatus::Paused(RepairPause::LostMaintenance)
    );
    assert!(matches!(
        repair.abandon(&session),
        Err(RepairError::MaintenanceActive)
    ));

    let fixture = setup();
    let repair = repairer(&fixture, &fixture.store);
    let session = session_in(&fixture, Uuid::from_u128(0x82));
    assert!(repair.abandon(&session).is_err());
}

#[test]
fn resume_reports_version_unknown_and_non_normal_root() {
    let fixture = setup();
    let repair = repairer(&fixture, &fixture.store);
    let session = session_in(&fixture, Uuid::from_u128(0x83));
    let mut older = current_head(&fixture.store);
    older.version = 0;
    set_head(&fixture.store, older);
    let outcome = repair.resume(&session, None).unwrap();
    assert_eq!(
        outcome.status,
        RepairStatus::Pending(RepairPending::VersionUnknown)
    );

    let fixture = setup();
    let repair = repairer(&fixture, &fixture.store);
    let mut initializing = current_head(&fixture.store);
    initializing.mode = Mode::Initializing;
    set_head(&fixture.store, initializing);
    assert!(matches!(
        repair.resume(&session_in(&fixture, Uuid::from_u128(0x84)), None),
        Err(RepairError::NotNormal)
    ));
}

#[test]
fn inspect_stops_when_maintenance_is_active() {
    let fixture = setup();
    let repair = repairer(&fixture, &fixture.store);
    let mut head = current_head(&fixture.store);
    head.mode = Mode::Maintenance;
    head.maintenance = Some(Maintenance {
        task_id: Uuid::from_u128(0x900),
        purpose: MaintenancePurpose::Repair,
    });
    set_head(&fixture.store, head);
    let inspection = repair.inspect(&fixture.failure, Some(&source())).unwrap();
    assert_eq!(
        inspection.action,
        RepairAction::Stop(echo_core::domain::object_store::repair::RepairStop::MaintenanceActive)
    );
}

#[test]
fn confirm_rechecks_source_before_entering_maintenance() {
    let fixture = setup();
    let repair = get_ready(&fixture, &fixture.store);
    fixture.originals.remove(fixture.root, "fault.flac");
    let outcome = repair
        .confirm(
            &repair.inspect(&fixture.failure, Some(&source())).unwrap(),
            Some(&source()),
        )
        .unwrap();
    assert_eq!(
        outcome.status,
        RepairStatus::Pending(RepairPending::NoTrustedSource)
    );
    assert_eq!(current_head(&fixture.store).mode, Mode::Normal);
}

#[path = "support/object_store_repair_races.rs"]
mod races;

#[path = "support/object_store_repair_contention.rs"]
mod contention;
