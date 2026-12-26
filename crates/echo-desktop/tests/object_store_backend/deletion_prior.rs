//! Deletion review and prior-writer resolution coverage.

use super::context;
use super::runtime_support;
use super::support::BackendHarness;
use echo_desktop::runtime::object_store::{
    ObjectStoreBackendCommand, ObjectStoreBackendResponse, ObjectStoreSyncBackend,
    ObjectStoreSyncContext, ObjectStoreVault,
};
use uuid::Uuid;

#[test]
fn deletion_review_detects_remote_scope_change_and_reconfirm_publishes() {
    use echo_core::domain::object_store::Record;
    use echo_desktop::ipc::object_store_sync::{
        ObjectStoreDeletionDecisionDto, ObjectStoreDeletionResolveRequest,
    };

    let harness = BackendHarness::new();
    harness.write_local_audio();
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = context(&harness.fixture, &vault);
    harness.commit_song_deletion(harness.fixture.root, runtime_support::SONG);

    let reviews = match harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::DeletionReviews)
        .unwrap()
    {
        ObjectStoreBackendResponse::DeletionReviews(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(reviews.reviews.len(), 1);
    let review = &reviews.reviews[0];
    assert_eq!(review.key_kind, "songs");
    assert_eq!(review.local_id, runtime_support::SONG.to_string());
    assert_eq!(review.shared_id, Some(runtime_support::SONG.to_string()));
    assert!(!review.changed);
    assert_eq!(review.state, "finalized");

    harness.publish_remote([echo_core::application::object_store::Change::from(
        Record::Favorite {
            song_id: runtime_support::SONG,
            liked: true,
        },
    )]);
    harness.apply_remote_incremental(harness.fixture.root);
    let changed = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::DeletionResolve(ObjectStoreDeletionResolveRequest {
                review_id: review.review_id.clone(),
                decision: ObjectStoreDeletionDecisionDto::PublishDelete,
            }),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::DeletionResolve(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        changed.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Conflict
    );
    let changed_review = changed.review.expect("changed review is returned");
    assert!(changed_review.changed);
    assert!(changed_review.changed_count >= 1);

    let confirmed = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::DeletionResolve(ObjectStoreDeletionResolveRequest {
                review_id: changed_review.review_id,
                decision: ObjectStoreDeletionDecisionDto::Reconfirm,
            }),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::DeletionResolve(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        confirmed.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Completed
    );
    assert!(confirmed.review.is_none());
    let catalog =
        echo_core::application::object_store::Catalog::load(harness.fixture.store.as_ref())
            .unwrap();
    assert!(catalog
        .get(echo_core::domain::object_store::ObjectKey::uuid(
            echo_core::domain::object_store::Kind::Song,
            runtime_support::SONG,
        ))
        .is_none());
}

fn prior_writer_harness() -> (BackendHarness, Uuid) {
    use echo_core::domain::ids::Revision;
    use echo_core::domain::library::{PlaylistRecord, PortableRecord};

    let harness = BackendHarness::new();
    harness.write_local_audio();
    let local_list = Uuid::from_u128(0xaaaa_aaaa_aaaa_4aaa_8aaa_aaaa_aaaa_aaaa);
    let device = echo_core::application::ports::DeviceIdProvider::current_device_id(
        harness.fixture.database.as_ref(),
    );
    harness.commit_local(
        harness.fixture.root,
        vec![PortableRecord::Playlist(PlaylistRecord {
            playlist_uuid: local_list,
            revision: Revision::INITIAL,
            updated_by_device_id: device,
            hlc: echo_core::domain::library::HybridLogicalClock::new(1, 0),
            display_name: "Pending local list".into(),
            created_at: Some(1),
            cover_asset: None,
        })],
    );
    harness.admit_local_edits(harness.fixture.root);
    let cloned = harness.fixture.add_cloned_root();
    harness.confirm_join_clone(cloned);
    (harness, local_list)
}

#[test]
fn prior_writer_lists_pending_operations_and_accepts_current_without_replay() {
    use echo_desktop::ipc::object_store_sync::{
        ObjectStorePriorWriterDecisionDto, ObjectStorePriorWriterResolveRequest,
    };

    let (harness, local_list) = prior_writer_harness();
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = ObjectStoreSyncContext {
        root: harness.active_root(),
        config: &harness.fixture.config,
        vault: &vault,
    };
    let writers = match harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::PriorWriters)
        .unwrap()
    {
        ObjectStoreBackendResponse::PriorWriters(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(writers.writers.len(), 1);
    let prior = &writers.writers[0];
    assert!(prior.pending);
    assert_eq!(prior.retained_pending_operations, 1);
    assert_eq!(prior.frozen_batch_id, None);
    assert!(prior.terminal.is_none());
    assert!(!prior.accepted);
    assert!(prior
        .differences
        .iter()
        .any(|difference| difference.kind == "playlist"
            && difference.object_id.as_deref() == Some(local_list.to_string().as_str())));

    let resolved = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::PriorWriterResolve(ObjectStorePriorWriterResolveRequest {
                writer_id: prior.writer_id.clone(),
                decision: ObjectStorePriorWriterDecisionDto::AcceptCurrent,
            }),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::PriorWriterResolve(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert!(resolved.accepted);
    assert_eq!(resolved.writer_id, prior.writer_id);
    assert_eq!(
        resolved.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Completed
    );
    let after = match harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::PriorWriters)
        .unwrap()
    {
        ObjectStoreBackendResponse::PriorWriters(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert!(after.writers[0].accepted);
    assert!(!after.writers[0].pending);
    let catalog =
        echo_core::application::object_store::Catalog::load(harness.fixture.store.as_ref())
            .unwrap();
    assert!(catalog
        .get(echo_core::domain::object_store::ObjectKey::uuid(
            echo_core::domain::object_store::Kind::Playlist,
            local_list,
        ))
        .is_none());
}

#[test]
fn prior_writer_submit_new_edit_publishes_a_new_operation_based_on_current() {
    use echo_desktop::ipc::object_store_sync::{
        ObjectStorePriorWriterDecisionDto, ObjectStorePriorWriterResolveRequest,
    };

    let (harness, local_list) = prior_writer_harness();
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = ObjectStoreSyncContext {
        root: harness.active_root(),
        config: &harness.fixture.config,
        vault: &vault,
    };
    let writers = match harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::PriorWriters)
        .unwrap()
    {
        ObjectStoreBackendResponse::PriorWriters(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    let prior = &writers.writers[0];
    let resolved = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::PriorWriterResolve(ObjectStorePriorWriterResolveRequest {
                writer_id: prior.writer_id.clone(),
                decision: ObjectStorePriorWriterDecisionDto::SubmitNewEdit,
            }),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::PriorWriterResolve(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert!(resolved.accepted);
    assert_eq!(
        resolved.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Completed
    );
    let catalog =
        echo_core::application::object_store::Catalog::load(harness.fixture.store.as_ref())
            .unwrap();
    assert!(catalog
        .get(echo_core::domain::object_store::ObjectKey::uuid(
            echo_core::domain::object_store::Kind::Playlist,
            local_list,
        ))
        .is_some());
}

#[test]
fn deletion_resolve_keep_remote_and_undo_restore_song_without_deleting() {
    use echo_core::application::object_store::identity::Evidence;
    use echo_core::application::object_store::join::LocalManifest;
    use echo_desktop::ipc::object_store_sync::{
        ObjectStoreDeletionDecisionDto, ObjectStoreDeletionResolveRequest,
    };

    for decision in [
        ObjectStoreDeletionDecisionDto::KeepRemote,
        ObjectStoreDeletionDecisionDto::Undo,
    ] {
        let harness = BackendHarness::new();
        harness.write_local_audio();
        let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
        let ctx = context(&harness.fixture, &vault);
        harness.commit_song_deletion(harness.fixture.root, runtime_support::SONG);
        let reviews = match harness
            .backend
            .execute(&ctx, ObjectStoreBackendCommand::DeletionReviews)
            .unwrap()
        {
            ObjectStoreBackendResponse::DeletionReviews(dto) => dto,
            other => panic!("unexpected response: {other:?}"),
        };
        let review = reviews.reviews.first().expect("deletion review exists");
        let resolved = match harness
            .backend
            .execute(
                &ctx,
                ObjectStoreBackendCommand::DeletionResolve(ObjectStoreDeletionResolveRequest {
                    review_id: review.review_id.clone(),
                    decision,
                }),
            )
            .unwrap()
        {
            ObjectStoreBackendResponse::DeletionResolve(dto) => dto,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(
            resolved.outcome.kind,
            echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Completed
        );
        assert!(resolved.review.is_none());
        let replay = harness
            .fixture
            .deps
            .control
            .durability()
            .unwrap()
            .recover(harness.fixture.root)
            .unwrap();
        let manifest = LocalManifest::read(&replay, &Evidence::default()).unwrap();
        assert!(
            manifest
                .songs
                .values()
                .any(|song| song.record.song_uuid == runtime_support::SONG),
            "decision {decision:?} must restore the remote song locally"
        );
        let catalog =
            echo_core::application::object_store::Catalog::load(harness.fixture.store.as_ref())
                .unwrap();
        assert!(catalog
            .get(echo_core::domain::object_store::ObjectKey::uuid(
                echo_core::domain::object_store::Kind::Song,
                runtime_support::SONG,
            ))
            .is_some());
        let after = match harness
            .backend
            .execute(&ctx, ObjectStoreBackendCommand::DeletionReviews)
            .unwrap()
        {
            ObjectStoreBackendResponse::DeletionReviews(dto) => dto,
            other => panic!("unexpected response: {other:?}"),
        };
        assert!(after.reviews.is_empty());
    }
}
