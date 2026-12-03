//! Bounded publication batches: a page larger than one batch must publish its
//! earlier batches even when a resource in a later batch is unavailable.

use super::*;

/// A first-time replica sync with more objects than one batch used to stage
/// the whole page before publishing anything, so one missing resource left
/// every song unavailable. The first full batch must now be published before
/// the failing batch is attempted.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn publication_publishes_completed_batches_before_a_later_batch_fails() {
    use echo_core::domain::ids::SongId;
    use std::collections::HashSet;

    let fixture = LanMergeFixture::new().await;
    let host_resources = FileResourceStore::new(
        fixture
            .directory
            .path()
            .canonicalize()
            .unwrap()
            .join("host-resources"),
    )
    .unwrap();

    // One more batch than the bound, plus a second object in the failing batch
    // so the assertion can prove the failure stopped exactly one batch.
    let song_count = RESOURCE_PUBLICATION_BATCH_OBJECTS + 2;
    let mut songs = Vec::with_capacity(song_count);
    let mut previous = fixture.host_mutation;
    for index in 0..song_count {
        let id = SongId::new();
        let bytes = format!("batch publication audio {index}").into_bytes();
        let relative_path = format!("media/{id}.flac");
        let manifest = SharedResourceManifest::new(
            SharedResourceKind::Audio,
            ResourceDigest::from_bytes(*blake3::hash(&bytes).as_bytes()),
            bytes.len() as u64,
            "audio/flac".to_owned(),
            &relative_path,
        )
        .unwrap();
        let (_, mutation) = publish_test_song(
            &fixture.host,
            fixture.peer.binding,
            id,
            u64::try_from(index).unwrap() + 2,
            Some(previous),
            vec![manifest.clone()],
        );
        previous = mutation;
        songs.push((id, manifest, bytes));
    }
    // `pending_remote_resource_sets` orders by object type then object UUID;
    // every object here is a song, so the UUID order selects the same object
    // that lands in the second batch.
    songs.sort_by_key(|(id, _, _)| id.to_string());
    let first_missing = RESOURCE_PUBLICATION_BATCH_OBJECTS;
    for (index, (_, manifest, bytes)) in songs.iter().enumerate() {
        if index == first_missing {
            continue;
        }
        host_resources
            .import_reader(
                fixture.peer.host_device_id,
                &PrepareResource {
                    binding: fixture.peer.binding,
                    resource: ResourceRefDto::from(manifest),
                },
                &mut std::io::Cursor::new(bytes),
            )
            .unwrap();
    }

    assert_eq!(
        fixture
            .provisioner
            .merge_peer_library(
                &fixture.client,
                &fixture.peer,
                &fixture.endpoint,
                &fixture.resources,
                fixture.root,
            )
            .await,
        Err(SyncRuntimeError::SyncResourceUnavailable)
    );

    let pending = fixture
        .replica
        .pending_remote_resource_sets(fixture.root)
        .unwrap();
    let pending_ids: HashSet<SongId> = pending
        .iter()
        .map(|(object, _)| match object {
            ObjectKey::Song(id) => *id,
            _ => panic!("unexpected non-song object in publication page"),
        })
        .collect();
    let expected: HashSet<SongId> = songs[first_missing..]
        .iter()
        .map(|(id, _, _)| *id)
        .collect();
    assert_eq!(
        pending_ids, expected,
        "only the failing batch may remain unpublished"
    );
    assert_eq!(
        pending.len(),
        song_count - RESOURCE_PUBLICATION_BATCH_OBJECTS,
        "the completed first batch must stay published"
    );
    assert!(
        pending.len() < song_count,
        "the old whole-page staging published nothing"
    );
}
