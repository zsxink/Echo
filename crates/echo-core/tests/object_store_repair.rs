//! OS-08 targeted original repair: read-only inspection, exclusive execution,
//! resume and explicit abandonment.
#![allow(clippy::too_many_lines)]

#[path = "support/object_store.rs"]
mod memory;
#[path = "support/object_store_maintenance.rs"]
mod support;

use echo_core::application::object_store::maintenance::{
    Repair, RepairAction, RepairError, RepairFailure, RepairPause, RepairPending, RepairSource,
    RepairStatus, RepairStop, SourceState,
};
use echo_core::application::ports::object_store::{
    ContentStore, LocalOriginalSource, Start, StoreError, VersionStore,
};
use echo_core::domain::library::LibraryRelativePath;
use echo_core::domain::object_store::repair::{ReferenceState, RemoteObjectState};
use echo_core::domain::object_store::{Digest, Resource, ResourceKind};
use echo_core::{LibraryRootId, RelativeMediaPath};
use std::collections::BTreeMap;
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

struct FaultyContent<'a> {
    inner: &'a memory::MemoryStore,
    open: Option<StoreError>,
    create: Option<StoreError>,
}
impl ContentStore for FaultyContent<'_> {
    fn open(
        &self,
        resource: &Resource,
        start: Start<'_>,
    ) -> echo_core::application::ports::object_store::StoreResult<
        echo_core::application::ports::object_store::ContentStream,
    > {
        if let Some(error) = self.open {
            return Err(error);
        }
        self.inner.open(resource, start)
    }
    fn create(
        &self,
        resource: &Resource,
        reader: &mut dyn Read,
    ) -> echo_core::application::ports::object_store::StoreResult<String> {
        if let Some(error) = self.create {
            return Err(error);
        }
        self.inner.create(resource, reader)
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
    let (store, _catalog) = fresh_store();
    let space = store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .resource_space_id;
    let bytes = b"repair-audio";
    let resource = Resource {
        digest: Digest::of(bytes),
        byte_len: bytes.len() as u64,
        resource_space_id: space,
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![Uuid::from_u128(0x60)],
    };
    let song = echo_core::domain::object_store::Record::Song {
        song_id: Uuid::from_u128(0x60),
        audio: resource.digest,
        path: RelativeMediaPath::new("song.flac").unwrap(),
        added_at: 1,
        title: None,
        artist: None,
        album: None,
        lyrics: None,
        cover: None,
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
            song,
            echo_core::domain::object_store::Record::Resource {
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
    originals.put(root, "song.flac", bytes);
    Fixture {
        store,
        originals,
        root,
        resource,
        failure,
    }
}

fn repair<'a>(fixture: &'a Fixture, content: &'a dyn ContentStore) -> Repair<'a> {
    Repair {
        version: &fixture.store,
        content,
        originals: &fixture.originals,
        root: fixture.root,
    }
}

#[test]
fn inspect_repairs_missing_remote_with_present_source() {
    let fixture = setup();
    fixture
        .store
        .0
        .lock()
        .unwrap()
        .objects
        .remove(&fixture.resource.key());
    let inspection = repair(&fixture, &fixture.store)
        .inspect(
            &fixture.failure,
            Some(&RepairSource {
                path: LibraryRelativePath::new("song.flac").unwrap(),
            }),
        )
        .unwrap();
    assert_eq!(inspection.reference, ReferenceState::Referenced);
    assert_eq!(inspection.remote, RemoteObjectState::Missing);
    assert_eq!(inspection.source, SourceState::Present);
    assert_eq!(inspection.action, RepairAction::Repair);
}

#[test]
fn inspect_reuses_present_remote_and_pending_when_source_is_bad() {
    let fixture = setup();
    let inspection = repair(&fixture, &fixture.store)
        .inspect(
            &fixture.failure,
            Some(&RepairSource {
                path: LibraryRelativePath::new("song.flac").unwrap(),
            }),
        )
        .unwrap();
    assert_eq!(inspection.action, RepairAction::ReuseExisting);

    let fixture = setup();
    fixture
        .store
        .0
        .lock()
        .unwrap()
        .objects
        .remove(&fixture.resource.key());
    let inspection = repair(&fixture, &fixture.store)
        .inspect(&fixture.failure, None)
        .unwrap();
    assert_eq!(
        inspection.action,
        RepairAction::Pending(RepairPending::NoTrustedSource)
    );

    let fixture = setup();
    fixture
        .store
        .0
        .lock()
        .unwrap()
        .objects
        .remove(&fixture.resource.key());
    fixture.originals.put(fixture.root, "song.flac", b"wrong");
    let inspection = repair(&fixture, &fixture.store)
        .inspect(
            &fixture.failure,
            Some(&RepairSource {
                path: LibraryRelativePath::new("song.flac").unwrap(),
            }),
        )
        .unwrap();
    assert_eq!(
        inspection.action,
        RepairAction::Pending(RepairPending::SourceMismatch)
    );
}

#[test]
fn inspect_remote_permission_unavailable_and_unknown_become_pending() {
    for (error, pending) in [
        (StoreError::Denied, RepairPending::PermissionDenied),
        (StoreError::Unavailable, RepairPending::RemoteUnavailable),
        (StoreError::Unknown, RepairPending::RemoteUnavailable),
    ] {
        let fixture = setup();
        let content = FaultyContent {
            inner: &fixture.store,
            open: Some(error),
            create: None,
        };
        let inspection = repair(&fixture, &content)
            .inspect(
                &fixture.failure,
                Some(&RepairSource {
                    path: LibraryRelativePath::new("song.flac").unwrap(),
                }),
            )
            .unwrap();
        assert_eq!(inspection.action, RepairAction::Pending(pending));
    }
}

#[test]
fn inspect_rejects_wrong_binding_version_and_non_normal_root() {
    let fixture = setup();
    let mut failure = fixture.failure.clone();
    failure.library_id = Uuid::from_u128(0x999);
    let inspection = repair(&fixture, &fixture.store)
        .inspect(&failure, None)
        .unwrap();
    assert_eq!(
        inspection.action,
        RepairAction::Stop(RepairStop::GenerationChanged)
    );

    let mut failure = fixture.failure.clone();
    failure.root_version = 999;
    let inspection = repair(&fixture, &fixture.store)
        .inspect(&failure, None)
        .unwrap();
    assert_eq!(
        inspection.action,
        RepairAction::Pending(RepairPending::VersionUnknown)
    );

    let initial_store = memory::MemoryStore::default();
    initial_store
        .publish(
            echo_core::application::ports::object_store::Condition::Create,
            &echo_core::domain::object_store::Head::initial(Uuid::from_u128(1), Uuid::from_u128(2)),
        )
        .unwrap();
    let mut failure = fixture.failure;
    failure.root_version = 1;
    let fixture = Fixture {
        store: initial_store,
        originals: Origins::new(),
        root: LibraryRootId::from_uuid(Uuid::from_u128(1)),
        resource: fixture.resource,
        failure,
    };
    assert!(matches!(
        repair(&fixture, &fixture.store).inspect(&fixture.failure, None),
        Err(RepairError::NotNormal)
    ));
}

#[test]
fn inspect_not_indexed_and_revoked_reference_are_stopped() {
    let fixture = setup();
    let mut failure = fixture.failure.clone();
    failure.digest = Digest::of(b"absent");
    failure.physical_key = echo_core::domain::object_store::blob_key(
        fixture.resource.resource_space_id,
        failure.digest,
    );
    let inspection = repair(&fixture, &fixture.store)
        .inspect(&failure, None)
        .unwrap();
    assert_eq!(
        inspection.action,
        RepairAction::Stop(RepairStop::NotIndexed)
    );

    let (store, _catalog) = fresh_store();
    let space = store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .resource_space_id;
    let image_bytes = b"image";
    let image = Resource {
        digest: Digest::of(image_bytes),
        byte_len: image_bytes.len() as u64,
        resource_space_id: space,
        kind: ResourceKind::Image,
        mime: "image/png".into(),
        songs: Vec::new(),
    };
    store
        .0
        .lock()
        .unwrap()
        .objects
        .insert(image.key(), image_bytes.to_vec());
    let catalog = publish(
        &store,
        vec![echo_core::domain::object_store::Record::Resource {
            resource: image.clone(),
        }],
    );
    let head = catalog.snapshot().head.clone();
    let failure = RepairFailure::for_resource(
        head.library_id,
        head.generation,
        head.version,
        &image,
        echo_core::domain::object_store::repair::RepairReason::Missing,
    )
    .unwrap();
    let fixture = Fixture {
        store,
        originals: Origins::new(),
        root: LibraryRootId::from_uuid(Uuid::from_u128(1)),
        resource: image,
        failure,
    };
    let inspection = repair(&fixture, &fixture.store)
        .inspect(&fixture.failure, None)
        .unwrap();
    assert_eq!(
        inspection.action,
        RepairAction::Stop(RepairStop::ReferenceRevoked)
    );
}

#[test]
fn confirm_repairs_the_target_and_switches_resource_space() {
    let fixture = setup();
    fixture
        .store
        .0
        .lock()
        .unwrap()
        .objects
        .remove(&fixture.resource.key());
    let repair = repair(&fixture, &fixture.store);
    let inspection = repair
        .inspect(
            &fixture.failure,
            Some(&RepairSource {
                path: LibraryRelativePath::new("song.flac").unwrap(),
            }),
        )
        .unwrap();
    let outcome = repair
        .confirm(
            &inspection,
            Some(&RepairSource {
                path: LibraryRelativePath::new("song.flac").unwrap(),
            }),
        )
        .unwrap();
    assert!(matches!(
        outcome.status,
        RepairStatus::Repaired { created: true }
    ));
    assert!(outcome.exit.is_some());
    let head = fixture
        .store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .clone();
    assert_eq!(head.mode, echo_core::domain::object_store::Mode::Normal);
    assert!(head.maintenance.is_none());
}

#[test]
fn confirm_non_repair_inspection_is_a_read_only_outcome() {
    let fixture = setup();
    let inspection = repair(&fixture, &fixture.store)
        .inspect(
            &fixture.failure,
            Some(&RepairSource {
                path: LibraryRelativePath::new("song.flac").unwrap(),
            }),
        )
        .unwrap();
    assert_eq!(inspection.action, RepairAction::ReuseExisting);
    let outcome = repair(&fixture, &fixture.store)
        .confirm(&inspection, None)
        .unwrap();
    assert_eq!(outcome.status, RepairStatus::ReusedExisting);
    assert!(outcome.exit.is_none());
}

#[test]
fn denied_create_pauses_then_resume_and_abandon_are_explicit() {
    let fixture = setup();
    fixture
        .store
        .0
        .lock()
        .unwrap()
        .objects
        .remove(&fixture.resource.key());
    let content = FaultyContent {
        inner: &fixture.store,
        open: None,
        create: Some(StoreError::Denied),
    };
    let repair = repair(&fixture, &content);
    let source = RepairSource {
        path: LibraryRelativePath::new("song.flac").unwrap(),
    };
    let inspection = repair.inspect(&fixture.failure, Some(&source)).unwrap();
    let outcome = repair.confirm(&inspection, Some(&source)).unwrap();
    assert_eq!(
        outcome.status,
        RepairStatus::Paused(RepairPause::PermissionDenied)
    );
    let session = outcome.session.expect("session");
    let head = fixture
        .store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .clone();
    assert_eq!(
        head.mode,
        echo_core::domain::object_store::Mode::Maintenance
    );
    let exit = repair.abandon(&session).unwrap();
    assert_eq!(exit.task_id, session.task_id);
    let head = fixture
        .store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .clone();
    assert_eq!(head.mode, echo_core::domain::object_store::Mode::Normal);

    let outcome = repair.resume(&session, Some(&source)).unwrap();
    assert!(matches!(
        outcome.status,
        RepairStatus::Stopped(_) | RepairStatus::Pending(_) | RepairStatus::Paused(_)
    ));
}

#[test]
fn invalid_failure_and_session_are_rejected() {
    let fixture = setup();
    let mut failure = fixture.failure.clone();
    failure.byte_len += 1;
    assert!(repair(&fixture, &fixture.store)
        .inspect(&failure, None)
        .is_err());
    let session = echo_core::domain::object_store::repair::RepairSession {
        task_id: Uuid::nil(),
        failure: fixture.failure.clone(),
        resource_space_id: Uuid::nil(),
        previous_key: fixture.failure.physical_key.clone(),
        target_key: fixture.failure.physical_key.clone(),
    };
    assert!(repair(&fixture, &fixture.store)
        .resume(&session, None)
        .is_err());
    assert!(repair(&fixture, &fixture.store).abandon(&session).is_err());
}
