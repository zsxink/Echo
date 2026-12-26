//! Recovery status is a read-only diagnostic, never a recovery run.
use super::*;
use echo_core::application::ports::{
    LibraryDurabilityPort, LibraryHistoryPort, LibraryProjectionPort, LibraryProjectionVerifiedPort,
};
use echo_core::domain::ids::LibraryRootId;
use echo_core::domain::library::durability::{
    ChangeOrigin, LibraryBatch, LibraryProjectionStatus, LibraryRecoveryRecords, LibraryReplay,
};
use echo_core::domain::library::{LibraryId, LibraryManifest};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct RecordingProjection {
    status_calls: Mutex<usize>,
    projected: Mutex<Vec<Arc<LibraryReplay>>>,
}

impl LibraryProjectionVerifiedPort for RecordingProjection {
    fn project_verified_library_suffix(
        &self,
        root: LibraryRootId,
        replay: &Arc<LibraryReplay>,
    ) -> Result<(), Error> {
        self.project_library_commits(root, replay)
    }
}

impl LibraryProjectionPort for RecordingProjection {
    fn projection_status(&self, _: LibraryRootId) -> Result<LibraryProjectionStatus, Error> {
        *self.status_calls.lock().unwrap() += 1;
        Ok(LibraryProjectionStatus::default())
    }
    fn read_recovery_records(&self, _: LibraryRootId) -> Result<LibraryRecoveryRecords, Error> {
        Ok(LibraryRecoveryRecords::default())
    }
    fn project_library_commits(
        &self,
        _: LibraryRootId,
        replay: &Arc<LibraryReplay>,
    ) -> Result<(), Error> {
        self.projected.lock().unwrap().push(Arc::clone(replay));
        Ok(())
    }
}

impl LibraryHistoryPort for RecordingProjection {
    fn capture_library_history(
        &self,
        _: LibraryRootId,
    ) -> Result<Vec<echo_core::domain::library::PortableRecordEnvelope>, Error> {
        Ok(Vec::new())
    }
}

#[test]
fn recovery_status_reads_the_head_without_recovery_writes_or_projection() {
    let fixture = ScanFixture::new();
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    fixture.control.set_manifest(
        fixture.root,
        LibraryManifest::new(library, "recovery-status"),
    );
    fixture
        .control
        .commit(
            fixture.root,
            &LibraryBatch::new(
                uuid::Uuid::new_v4(),
                library,
                ChangeOrigin::LocalEdit,
                vec![],
            ),
        )
        .unwrap();
    let records_before = fixture.control.records_of(fixture.root);

    let mut deps = (*fixture.deps).clone();
    let projection = std::sync::Arc::new(RecordingProjection::default());
    deps.history = Some(projection.clone());
    LibraryRepository::upsert(
        &fixture.database,
        &LibraryRoot::new(fixture.root, "/library".into(), true, true),
    )
    .expect("active root");
    let app = AppServices::new(
        std::sync::Arc::new(deps),
        ScanSupervisor::new(),
        StartupSupervisor::new(),
    );

    let status = app
        .library_recovery_status(fixture.root)
        .expect("status query");

    assert_eq!(
        status.directory_head_seq, 1,
        "the durable marker head is reported"
    );
    assert_eq!(status.projected_seq, 0);
    assert!(status.needs_projection);
    assert_eq!(
        fixture.control.recover_calls(),
        0,
        "status must not run strict recovery"
    );
    assert!(
        fixture.control.replay_modes().is_empty(),
        "status must not request a materializing replay"
    );
    assert_eq!(
        fixture.control.records_of(fixture.root),
        records_before,
        "status must not write directory records"
    );
    assert!(
        projection.projected.lock().unwrap().is_empty(),
        "status must not advance the projection watermark"
    );
    assert_eq!(*projection.status_calls.lock().unwrap(), 1);
    assert_eq!(
        fixture.control.recover(fixture.root).unwrap().commits.len(),
        1,
        "status must not create commits"
    );
}
