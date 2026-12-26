//! Identity mapping and playlist-name conflict coverage.

use super::context;
use super::runtime_support;
use super::support::BackendHarness;
use echo_desktop::runtime::object_store::{
    ObjectStoreBackendCommand, ObjectStoreBackendResponse, ObjectStoreSyncBackend,
    ObjectStoreSyncError, ObjectStoreVault,
};
use uuid::Uuid;

#[test]
fn identity_ambiguity_lists_candidates_and_resolves_selected_mapping() {
    use echo_core::application::object_store::Change;
    use echo_core::domain::object_store::{Record, Resource, ResourceKind};
    use echo_core::RelativeMediaPath;
    use echo_desktop::ipc::object_store_sync::{
        ObjectStoreIdentityChoiceDto, ObjectStoreIdentityResolveRequest,
        ObjectStoreMappingStatusDto,
    };

    let harness = BackendHarness::new();
    harness.write_local_audio();
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = context(&harness.fixture, &vault);

    let other = Uuid::from_u128(0x5555_5555_5555_4555_8555_5555_5555_5555);
    let local_extra = Uuid::from_u128(0x6666_6666_6666_4666_8666_6666_6666_6666);
    let digest = echo_core::domain::object_store::Digest::of(b"fixture-audio");
    let space = echo_core::application::object_store::Catalog::load(harness.fixture.store.as_ref())
        .unwrap()
        .snapshot()
        .head
        .resource_space_id;
    let mut songs = vec![runtime_support::SONG, other];
    songs.sort();
    harness.publish_remote([
        Change::from(Record::Resource {
            resource: Resource {
                digest,
                byte_len: 13,
                resource_space_id: space,
                kind: ResourceKind::Audio,
                mime: "audio/flac".into(),
                songs,
            },
        }),
        Change::from(Record::Song {
            song_id: other,
            audio: digest,
            path: RelativeMediaPath::new("media/other.flac").unwrap(),
            added_at: 2,
            title: Some("Other song".into()),
            artist: None,
            album: None,
            lyrics: None,
            cover: None,
        }),
    ]);
    harness.add_local_song(
        harness.fixture.root,
        &harness.fixture.library_path,
        local_extra,
        "media/local-extra.flac",
        b"fixture-audio",
        "Local extra",
    );

    let conflicts = match harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::IdentityConflicts)
        .unwrap()
    {
        ObjectStoreBackendResponse::IdentityConflicts(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(conflicts.total_songs, 2);
    let item = conflicts
        .items
        .iter()
        .find(|item| item.local_song_id == local_extra.to_string())
        .expect("ambiguous local song is listed");
    assert_eq!(item.status, ObjectStoreMappingStatusDto::Ambiguous);
    assert_eq!(item.suggested_shared_id, None);
    assert_eq!(item.candidates.len(), 2);

    let resolved = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::IdentityResolve(ObjectStoreIdentityResolveRequest {
                preview_id: conflicts.preview_id,
                choices: vec![ObjectStoreIdentityChoiceDto {
                    kind: "select".into(),
                    local_song_id: local_extra.to_string(),
                    shared_song_id: Some(other.to_string()),
                }],
            }),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::IdentityResolve(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(resolved.resolved, 1);
    assert_eq!(resolved.remaining, 0);
    assert_eq!(
        resolved.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Completed
    );
}

#[test]
fn playlist_duplicate_name_lists_conflict_and_renames_waiting_definition() {
    use echo_core::domain::ids::Revision;
    use echo_core::domain::library::{PlaylistRecord, PortableRecord};
    use echo_core::domain::object_store::{Digest, Record};
    use echo_desktop::ipc::object_store_sync::ObjectStorePlaylistRenameRequest;

    let harness = BackendHarness::new();
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = context(&harness.fixture, &vault);
    let local_list = Uuid::from_u128(0x7777_7777_7777_4777_8777_7777_7777_7777);
    let remote_list = Uuid::from_u128(0x8888_8888_8888_4888_8888_8888_8888_8888);
    let device = echo_core::application::ports::DeviceIdProvider::current_device_id(
        harness.fixture.database.as_ref(),
    );
    let local_record = PlaylistRecord {
        playlist_uuid: local_list,
        revision: Revision::INITIAL,
        updated_by_device_id: device,
        hlc: echo_core::domain::library::HybridLogicalClock::new(1, 0),
        display_name: "Café".into(),
        created_at: Some(1),
        cover_asset: None,
    };
    harness.commit_local(
        harness.fixture.root,
        vec![PortableRecord::Playlist(local_record)],
    );
    harness.publish_remote([echo_core::application::object_store::Change::from(
        Record::Playlist {
            playlist_id: remote_list,
            name: "Café".into(),
            created_at: Some(2),
            cover: None,
        },
    )]);
    harness.apply_remote_incremental(harness.fixture.root);

    let conflicts = match harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::PlaylistConflicts)
        .unwrap()
    {
        ObjectStoreBackendResponse::PlaylistConflicts(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(conflicts.conflicts.len(), 1);
    let conflict = &conflicts.conflicts[0];
    assert_eq!(conflict.playlist_id, remote_list.to_string());
    assert_eq!(conflict.waiting_name, "Café");
    assert_eq!(conflict.local_name.as_deref(), Some("Café"));
    assert_eq!(conflict.local_playlist_id, Some(local_list.to_string()));
    assert_eq!(conflict.reason, "duplicate_name");
    assert_eq!(conflict.suggested_name.as_deref(), Some("Café (2)"));
    let _ = Digest::of(b"unused");

    assert!(matches!(
        harness.backend.execute(
            &ctx,
            ObjectStoreBackendCommand::PlaylistRename(ObjectStorePlaylistRenameRequest {
                playlist_id: remote_list.to_string(),
                name: "   ".into(),
            }),
        ),
        Err(ObjectStoreSyncError::Invalid { field: "name" })
    ));

    let renamed = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::PlaylistRename(ObjectStorePlaylistRenameRequest {
                playlist_id: remote_list.to_string(),
                name: conflict.suggested_name.clone().unwrap(),
            }),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::PlaylistRename(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(renamed.applied_name.as_deref(), Some("Café (2)"));
    assert_eq!(renamed.remaining, 0);
    assert_eq!(
        renamed.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Completed
    );
    let after = match harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::PlaylistConflicts)
        .unwrap()
    {
        ObjectStoreBackendResponse::PlaylistConflicts(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert!(after.conflicts.is_empty());
}
