use super::*;
use crate::domain::sync::{
    lan_commit_digest, ResourceDigest, SharedResourceKind, SharedResourceManifest,
};
use serde_json::json;

pub(super) struct Snapshot {
    pub(super) checkpoint: CommitCheckpoint,
    pub(super) records: Vec<HostSnapshotRecord>,
}

pub(super) fn read_snapshot(database: &SqliteDatabase, binding: SyncBinding) -> Snapshot {
    let session = database.create_host_snapshot(binding, 2, 60_000).unwrap();
    let mut records = Vec::new();
    let mut next = Some(0);
    while let Some(index) = next {
        let page = database
            .host_snapshot_page(binding, &session.token, index)
            .unwrap();
        assert_eq!(page.session, session);
        records.extend(page.records);
        next = page.next_page_index;
    }
    assert_eq!(records.len() as u64, session.record_count);
    Snapshot {
        checkpoint: session.checkpoint,
        records,
    }
}

pub(super) fn play_count(
    database: &SqliteDatabase,
    song: SongId,
    author: DeviceId,
    count: u64,
) -> MutationCandidate {
    MutationCandidate {
        origin_device_id: author,
        object: ObjectKey::PlayStats(song),
        payload: json!({
            "song_uuid": song,
            "revision": 1,
            "updated_by_device_id": author,
            "hlc": {"wall_secs": count, "counter": 0},
            "by_device": {author.as_uuid().to_string(): count}
        }),
        ..candidate(database, song)
    }
}

// Current hosts accumulate buckets at confirmation time. Exercise the
// snapshot fold with a valid log entry that carries only its author's bucket.
pub(super) fn publish_sparse_stats(
    database: &SqliteDatabase,
    binding: SyncBinding,
    stats: &MutationCandidate,
    previous: CommitCheckpoint,
) -> CommitCheckpoint {
    let mut checkpoint = database
        .stage_confirmation(binding, stats)
        .unwrap()
        .checkpoint
        .expect("accepted play statistics");
    let buckets = stats.payload["by_device"].to_string();
    checkpoint.digest = database
        .writer
        .run(move |connection| {
            let sequence = checkpoint.sequence.as_u64();
            let body: String = connection
                .query_row(
                    "SELECT canonical_json FROM sync_commits
                     WHERE commit_seq=?1 AND publication_state='pending'",
                    [sequence],
                    |row| row.get(0),
                )
                .map_err(storage)?;
            let value: serde_json::Value = serde_json::from_str(&body).unwrap();
            let original = format!(
                "\"by_device\":{}",
                value["mutation"]["payload"]["by_device"]
            );
            let body_with_one_bucket =
                body.replacen(&original, &format!("\"by_device\":{buckets}"), 1);
            assert_ne!(body, body_with_one_bucket);
            let digest =
                lan_commit_digest(sequence, &previous.digest, body_with_one_bucket.as_bytes())
                    .map_err(storage)?;
            connection
                .execute(
                    "UPDATE sync_commits SET canonical_json=?1,commit_digest=?2
                     WHERE commit_seq=?3 AND publication_state='pending'",
                    params![body_with_one_bucket, digest, sequence],
                )
                .map_err(storage)?;
            Ok(digest)
        })
        .unwrap();
    database.mark_published(checkpoint).unwrap();
    checkpoint
}

#[test]
fn baseline_and_suffix_match_genesis_with_versions_members_resources_and_merged_stats() {
    let (_directory, database, binding) = host();
    let song = SongId::new();
    let audio = SharedResourceManifest::new(
        SharedResourceKind::Audio,
        ResourceDigest::from_bytes([9; 32]),
        23,
        "audio/flac".into(),
        "media/snapshot.flac",
    )
    .unwrap();
    let song_candidate = MutationCandidate {
        resource_refs: vec![audio.clone()],
        payload: json!({
            "song_uuid": song, "relative_path": "media/snapshot.flac",
            "title": "published", "added_at": 1, "blake3_hash": audio.digest.to_hex()
        }),
        ..candidate(&database, song)
    };
    let song_checkpoint = publish(&database, binding, &song_candidate);
    let after_song = read_snapshot(&database, binding);

    let playlist = PlaylistId::new();
    let member = PlaylistItemId::new();
    let members = json!([{"song_uuid":song,"member_uuid":member,"position":0,"added_at":5}]);
    let playlist_candidate = MutationCandidate {
        origin_seq: 2,
        previous_mutation_id: Some(song_candidate.mutation_id),
        object: ObjectKey::Playlist(playlist),
        payload: json!({
            "playlist_uuid": playlist, "display_name": "Initial", "created_at": 2,
            "members": members, "hlc": {"wall_secs": 2, "counter": 0}
        }),
        ..candidate(&database, song)
    };
    let playlist_checkpoint = publish(&database, binding, &playlist_candidate);
    let a = DeviceId::new();
    let b = DeviceId::new();
    for (device, label) in [(a, "a"), (b, "b")] {
        database
            .authorize_sync_peer(binding, device, label.into(), format!("{label}-key"))
            .unwrap();
    }
    let stats_checkpoint = publish(&database, binding, &play_count(&database, song, a, 4));
    let between_stats = read_snapshot(&database, binding);
    let merged_checkpoint = publish_sparse_stats(
        &database,
        binding,
        &play_count(&database, song, b, 7),
        stats_checkpoint,
    );
    let after_stats = read_snapshot(&database, binding);

    let mut renamed = MutationCandidate {
        mutation_id: MutationId::new(),
        origin_seq: 3,
        previous_mutation_id: Some(playlist_candidate.mutation_id),
        base_object_version: Some(ObjectVersion::from_commit_seq(playlist_checkpoint.sequence)),
        ..playlist_candidate
    };
    renamed.payload["display_name"] = json!("Renamed");
    renamed.payload["hlc"]["wall_secs"] = json!(3);
    let checkpoint = publish(&database, binding, &renamed);
    let genesis = read_snapshot(&database, binding);
    assert_eq!(genesis.checkpoint, checkpoint);
    assert!(genesis.records.iter().any(|record| matches!(record,
        HostSnapshotRecord::Object { candidate, version, resources }
            if candidate.object == ObjectKey::Song(song)
            && *version == ObjectVersion::from_commit_seq(song_checkpoint.sequence)
            && resources == std::slice::from_ref(&audio)
            && candidate.resource_refs == *resources
    )));
    assert!(genesis.records.iter().any(|record| matches!(record,
        HostSnapshotRecord::Object { candidate, version, .. }
            if candidate.object == ObjectKey::Playlist(playlist)
            && *version == ObjectVersion::from_commit_seq(checkpoint.sequence)
            && candidate.payload["display_name"] == "Renamed"
            && candidate.payload["members"] == members
    )));
    assert!(genesis.records.iter().any(|record| matches!(record,
        HostSnapshotRecord::Object { candidate, version, .. }
            if candidate.object == ObjectKey::PlayStats(song)
            && *version == ObjectVersion::from_commit_seq(merged_checkpoint.sequence)
            && candidate.payload["by_device"] == json!({a.as_uuid().to_string():4,b.as_uuid().to_string():7})
    )));

    for prefix in [after_song, between_stats, after_stats] {
        replace_baseline(&database, prefix.checkpoint, &prefix.records);
        let from_baseline = read_snapshot(&database, binding);
        assert_eq!(from_baseline.checkpoint, genesis.checkpoint);
        assert_eq!(
            from_baseline.records, genesis.records,
            "snapshot changed at baseline {:?}",
            prefix.checkpoint.sequence
        );
    }
    assert_eq!(count_rows(&database, "sync_commits"), 5);
}
