#[allow(clippy::wildcard_imports)]
use super::*;

#[test]
#[allow(clippy::too_many_lines)] // Host-side anchor classification matrix.
fn published_page_reboots_only_verified_reclaimed_anchors() {
    let (directory, database, binding) = host();
    let root = active_root(&database);
    // Retained directory evidence is the only proof for a historical digest
    // after its online row was folded into the baseline.
    let registry = RootRegistry::new();
    let library_path = directory.path().join("library");
    std::fs::create_dir_all(&library_path).unwrap();
    registry.register(root, &library_path);
    let plane = std::sync::Arc::new(RootControlPlane::new(registry));
    plane
        .write_manifest(
            root,
            &LibraryManifest::new(
                crate::domain::library::LibraryId::from_uuid(uuid::Uuid::new_v4()),
                "anchor classification",
            ),
        )
        .unwrap();
    database.configure_library_control(plane);

    let chain = publish_chain(&database, binding, 3);
    let (peer, generation) = authorize(&database, binding, "peer");
    report(&database, root, peer, generation, chain[2].1);
    database.set_host_log_truncation(true).unwrap();
    assert_eq!(
        database.truncate_host_log(binding).unwrap(),
        Some(chain[2].1)
    );
    assert_eq!(baseline_sequence(&database), Some(3));

    // H is the normal continuation anchor even when the whole online suffix
    // was reclaimed.
    let (page, more) = database
        .published_commit_page(
            binding,
            chain[2].1.sequence,
            chain[2].1.digest,
            16,
            usize::MAX,
        )
        .unwrap();
    assert!(page.is_empty());
    assert!(!more);

    // Genesis and a retained lower anchor both ask for a re-bootstrap.
    for (sequence, digest) in [
        (CommitSeq::GENESIS, [0u8; 32]),
        (chain[0].1.sequence, chain[0].1.digest),
    ] {
        let error = database
            .published_commit_page(binding, sequence, digest, 16, usize::MAX)
            .unwrap_err();
        assert!(
            matches!(error, Error::SyncSnapshotRequired { .. }),
            "{error}"
        );
    }

    // A wrong digest is a bad anchor, never a re-bootstrap authorization.
    let error = database
        .published_commit_page(binding, chain[0].1.sequence, [0xee; 32], 16, usize::MAX)
        .unwrap_err();
    assert!(
        matches!(error, Error::Conflict { ref what, .. } if what == "commit anchor digest mismatch"),
        "{error}"
    );
    // The same rule applies at H itself.
    let error = database
        .published_commit_page(binding, chain[2].1.sequence, [0xee; 32], 16, usize::MAX)
        .unwrap_err();
    assert!(
        matches!(error, Error::Conflict { ref what, .. } if what == "commit anchor digest mismatch"),
        "{error}"
    );

    // Two retained records that prove different histories at one sequence are
    // a real fork, not a re-bootstrap hint.
    let envelope_json: String = database
        .with_reader(|connection| {
            connection
                .query_row(
                    "SELECT envelope_json FROM library_recovery_records
                     WHERE library_root_uuid=?1 AND row_kind='state'
                       AND json_extract(envelope_json,'$.payload.schema')='echo.sync.commit.v1'
                       AND json_extract(envelope_json,'$.payload.sequence')=1
                     ORDER BY object_key LIMIT 1",
                    params![root.to_string()],
                    |row| row.get(0),
                )
                .map_err(storage)
        })
        .unwrap();
    let mut forked: serde_json::Value = serde_json::from_str(&envelope_json).unwrap();
    let previous_hex = forked["payload"]["previous_digest"]
        .as_str()
        .expect("retained predecessor");
    let previous: [u8; 32] = *blake3::Hash::from_hex(previous_hex).unwrap().as_bytes();
    let body = r#"{"fork":true}"#;
    let digest = crate::domain::sync::lan_commit_digest(1, &previous, body.as_bytes()).unwrap();
    forked["payload"]["body"] = serde_json::json!({"fork": true});
    forked["payload"]["original_body"] = serde_json::Value::String(body.to_owned());
    forked["payload"]["digest"] =
        serde_json::Value::String(blake3::Hash::from_bytes(digest).to_hex().to_string());
    let object_key = format!("fork:{}", uuid::Uuid::new_v4());
    database
        .writer
        .run(move |connection| {
            connection
                .execute(
                    "INSERT INTO library_recovery_records(library_root_uuid,object_key,envelope_json,row_kind)
                     VALUES(?1,?2,?3,'state')",
                    params![root.to_string(), object_key, forked.to_string()],
                )
                .map_err(storage)?;
            Ok(())
        })
        .unwrap();
    let error = database
        .published_commit_page(
            binding,
            chain[0].1.sequence,
            chain[0].1.digest,
            16,
            usize::MAX,
        )
        .unwrap_err();
    assert!(
        matches!(error, Error::Conflict { ref what, .. } if what == "retained ledger has a forked history"),
        "{error}"
    );
}

#[test]
fn an_unknown_reclaimed_anchor_does_not_trigger_a_rebootstrap() {
    let (_directory, database, binding) = host();
    let root = active_root(&database);
    // Without a retained directory ledger there is no evidence that an anchor
    // below H ever existed, so the host must keep the ordinary conflict.
    let chain = publish_chain(&database, binding, 2);
    let (peer, generation) = authorize(&database, binding, "peer");
    report(&database, root, peer, generation, chain[1].1);
    database.set_host_log_truncation(true).unwrap();
    assert_eq!(
        database.truncate_host_log(binding).unwrap(),
        Some(chain[1].1)
    );
    let error = database
        .published_commit_page(
            binding,
            chain[0].1.sequence,
            chain[0].1.digest,
            16,
            usize::MAX,
        )
        .unwrap_err();
    assert!(
        matches!(error, Error::Conflict { ref what, .. } if what == "requested commit anchor is unavailable"),
        "{error}"
    );
}

#[test]
#[allow(clippy::too_many_lines)] // One end-to-end proof of D37 + LD-15 coexistence.
fn reclamation_preserves_recovery_facts_and_restarts_never_refill_the_log() {
    let (directory, database, binding, root, plane, manifest) = production_host();
    let chain = publish_chain(&database, binding, 3);

    // Local work that has not been published must survive reclamation: a
    // pending playlist mutation plus its outbox entry.
    let playlist = PlaylistId::new();
    PlaylistRepository::create(&database, playlist, root, "Local pending").unwrap();

    // Confirmed history, conflicts and aliases are directory evidence too.
    let conflict = uuid::Uuid::new_v4();
    let alias_song = SongId::new();
    let canonical_song = SongId::new();
    let alias_member = PlaylistItemId::new();
    let canonical_member = PlaylistItemId::new();
    database
        .writer
        .run(move |connection| {
            connection
                .execute(
                    "INSERT INTO sync_conflicts VALUES(?1,'song',?2,1,2,?3,?4,NULL)",
                    params![
                        conflict.to_string(),
                        SongId::new().to_string(),
                        r#"{"title":"loser"}"#,
                        r#"{"title":"winner"}"#
                    ],
                )
                .map_err(storage)?;
            connection
                .execute(
                    "INSERT INTO sync_song_aliases(alias_song_uuid,canonical_song_uuid,commit_seq)
                     VALUES(?1,?2,1)",
                    params![alias_song.to_string(), canonical_song.to_string()],
                )
                .map_err(storage)?;
            connection
                .execute(
                    "INSERT INTO sync_member_aliases(playlist_uuid,alias_member_uuid,canonical_member_uuid,commit_seq)
                     VALUES(?1,?2,?3,2)",
                    params![
                        playlist.to_string(),
                        alias_member.to_string(),
                        canonical_member.to_string()
                    ],
                )
                .map_err(storage)?;
            Ok(())
        })
        .unwrap();

    let before = preserved_facts(&database);
    let (peer, generation) = authorize(&database, binding, "peer");
    report(&database, root, peer, generation, chain[2].1);
    database.set_host_log_truncation(true).unwrap();
    assert_eq!(
        database.truncate_host_log(binding).unwrap(),
        Some(chain[2].1)
    );
    assert_eq!(published_rows(&database), 0);
    assert_eq!(baseline_sequence(&database), Some(3));
    assert_eq!(preserved_facts(&database), before);

    // Re-submitting a reclaimed event is still an exact inbox retry: the same
    // checkpoint comes back and the online log is not repopulated.
    let replay_submission = database.stage_confirmation(binding, &chain[0].0).unwrap();
    assert_eq!(replay_submission.checkpoint, Some(chain[0].1));
    assert_eq!(published_rows(&database), 0);
    let receipt = database
        .published_confirmation(binding, &chain[0].0)
        .unwrap()
        .expect("published receipt survives reclamation");
    assert_eq!(receipt.checkpoint, Some(chain[0].1));
    assert_eq!(preserved_facts(&database), before);

    // Ordinary startup and sync catch-up replay the retained directory history
    // through both recovery entry points. The folded baseline must absorb every
    // replayed commit instead of refilling the rows reclaim deliberately left
    // out of the online log. Repeating both paths is idempotent.
    let replay = plane.durability().unwrap().recover(root).unwrap();
    let context = recovery_context(
        &database,
        root,
        &manifest,
        RecoverySessionRole::Host,
        chain[2].1,
    );
    for _ in 0..2 {
        database.project_library_commits(root, &replay).unwrap();
        database.retry_library_sync_state(context).unwrap();
        assert_eq!(count_rows(&database, "sync_commits"), 0);
        assert_eq!(baseline_sequence(&database), Some(3));
        assert_eq!(preserved_facts(&database), before);
    }

    // Selecting another root archives and later restores the reclaimed
    // context without turning the baseline back into an online suffix.
    let other = LibraryRootId::new();
    LibraryRepository::upsert(
        &database,
        &LibraryRoot::new(other, directory.path().join("other"), false, true),
    )
    .unwrap();
    database.select_sync_context(other).unwrap();
    database.select_sync_context(root).unwrap();
    assert_eq!(baseline_sequence(&database), Some(3));
    assert_eq!(count_rows(&database, "sync_commits"), 0);
    assert_eq!(preserved_facts(&database), before);
    database.project_library_commits(root, &replay).unwrap();
    database.retry_library_sync_state(context).unwrap();
    assert_eq!(count_rows(&database, "sync_commits"), 0);
    assert_eq!(baseline_sequence(&database), Some(3));
    assert_eq!(preserved_facts(&database), before);

    // A real SQLite close/reopen keeps the committed baseline and every
    // preserved fact, and replaying after restart is still a no-op for the log.
    drop(database);
    let database = SqliteDatabase::open(directory.path().join("echo.db")).unwrap();
    database.configure_library_control(plane.clone());
    let replay = plane.durability().unwrap().recover(root).unwrap();
    database.project_library_commits(root, &replay).unwrap();
    database.retry_library_sync_state(context).unwrap();
    assert_eq!(count_rows(&database, "sync_commits"), 0);
    assert_eq!(baseline_sequence(&database), Some(3));
    assert_eq!(preserved_facts(&database), before);
}

#[test]
#[allow(clippy::too_many_lines)] // Trusted rebuild and damaged-evidence branches share one fixture.
fn trusted_rebuild_restores_full_history_and_damaged_evidence_stays_conservative() {
    let (directory, database, binding, root, plane, manifest) = production_host();
    let chain = publish_chain(&database, binding, 3);
    let (peer, generation) = authorize(&database, binding, "peer");
    report(&database, root, peer, generation, chain[2].1);
    database.set_host_log_truncation(true).unwrap();
    assert_eq!(
        database.truncate_host_log(binding).unwrap(),
        Some(chain[2].1)
    );
    let replay = plane.durability().unwrap().recover(root).unwrap();

    // Simulate total SQLite loss: the verified directory remains, and an
    // explicit rebuild may reconstruct the disposable read model and the
    // protocol projection from its evidence. A fresh path represents the
    // empty database left after loss without racing the old writer shutdown.
    let rebuilt_directory = tempfile::tempdir().unwrap();
    drop(database);
    let rebuilt = SqliteDatabase::open(rebuilt_directory.path().join("echo.db")).unwrap();
    LibraryRepository::upsert(
        &rebuilt,
        &LibraryRoot::new(root, directory.path().join("library"), true, true),
    )
    .unwrap();
    rebuilt.bind_sync_library(binding, true, root).unwrap();
    rebuilt.configure_library_control(plane.clone());
    rebuilt.project_library_commits(root, &replay).unwrap();
    let context = recovery_context(
        &rebuilt,
        root,
        &manifest,
        RecoverySessionRole::Host,
        chain[2].1,
    );
    rebuilt.retry_library_sync_state(context).unwrap();

    assert_eq!(count_rows(&rebuilt, "sync_commits"), 3);
    assert_eq!(
        rebuilt.latest_published_sync_checkpoint(binding).unwrap(),
        chain[2].1
    );
    let page = rebuilt
        .published_commits_after(binding, CommitSeq::GENESIS, [0; 32], 10)
        .unwrap();
    assert_eq!(
        page.iter()
            .map(|commit| (commit.sequence.as_u64(), commit.digest))
            .collect::<Vec<_>>(),
        chain
            .iter()
            .map(|(_, checkpoint)| (checkpoint.sequence.as_u64(), checkpoint.digest))
            .collect::<Vec<_>>()
    );
    let receipt: Option<i64> = rebuilt
        .with_reader(|connection| {
            connection
                .query_row(
                    "SELECT commit_seq FROM sync_inbox
                     WHERE origin_device_id=?1 AND mutation_id=?2",
                    params![
                        chain[0].0.origin_device_id.as_uuid().to_string(),
                        chain[0].0.mutation_id.as_uuid().to_string()
                    ],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage)
        })
        .unwrap();
    assert_eq!(
        receipt,
        Some(i64::try_from(chain[0].1.sequence.as_u64()).unwrap())
    );
    assert_eq!(count_rows(&rebuilt, "songs"), 3);
    assert_eq!(baseline_sequence(&rebuilt), None);
    assert_eq!(count_rows(&rebuilt, "sync_inbox"), 3);

    // Missing evidence: one retained ledger state disappears. The result is a
    // conservative partial projection, never a fabricated prefix.
    let damaged_path = rebuilt_directory.path().join("damaged.db");
    let damaged = SqliteDatabase::open(&damaged_path).unwrap();
    LibraryRepository::upsert(
        &damaged,
        &LibraryRoot::new(root, directory.path().join("library"), true, true),
    )
    .unwrap();
    damaged.bind_sync_library(binding, true, root).unwrap();
    damaged.configure_library_control(plane);
    damaged.project_library_commits(root, &replay).unwrap();
    let removed = damaged
        .writer
        .run(move |connection| {
            connection
                .execute(
                    "DELETE FROM library_recovery_records
                     WHERE rowid = (
                         SELECT rowid FROM library_recovery_records
                         WHERE library_root_uuid=?1 AND row_kind='state'
                           AND json_extract(envelope_json,'$.payload.schema')='echo.sync.commit.v1'
                           AND json_extract(envelope_json,'$.payload.sequence')=2
                         LIMIT 1
                     )",
                    params![root.to_string()],
                )
                .map_err(storage)
        })
        .unwrap();
    assert_eq!(removed, 1);
    let context = recovery_context(
        &damaged,
        root,
        &manifest,
        RecoverySessionRole::Host,
        chain[2].1,
    );
    let status = damaged.retry_library_sync_state(context).unwrap();
    assert_eq!(count_rows(&damaged, "sync_commits"), 0);
    assert_eq!(count_rows(&damaged, "songs"), 3);
    assert!(status
        .unresolved
        .iter()
        .any(|record| record.reason == ProjectionUnresolvedReason::MissingSyncDependency));

    // Corrupted evidence: the retained original bytes no longer match the
    // canonical body. Recovery must fail and leave the user's catalog intact.
    let corrupted = damaged
        .writer
        .run(move |connection| {
            connection
                .execute(
                    "UPDATE library_recovery_records
                     SET envelope_json = json_set(
                         envelope_json,
                         '$.payload.original_body',
                         '{\"tampered\":true}'
                     )
                     WHERE rowid = (
                         SELECT rowid FROM library_recovery_records
                         WHERE library_root_uuid=?1 AND row_kind='state'
                           AND json_extract(envelope_json,'$.payload.schema')='echo.sync.commit.v1'
                           AND json_extract(envelope_json,'$.payload.sequence')=1
                         LIMIT 1
                     )",
                    params![root.to_string()],
                )
                .map_err(storage)
        })
        .unwrap();
    assert_eq!(corrupted, 1);
    let error = damaged.retry_library_sync_state(context).unwrap_err();
    assert!(
        format!("{error}").contains("ledger original body differs from retained value"),
        "{error}"
    );
    assert_eq!(count_rows(&damaged, "sync_commits"), 0);
    assert_eq!(count_rows(&damaged, "songs"), 3);
}

#[test]
fn production_baseline_write_matches_the_genesis_replay() {
    let (_directory, database, binding) = host();
    let root = active_root(&database);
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
        payload: serde_json::json!({
            "song_uuid": song, "relative_path": "media/snapshot.flac",
            "title": "published", "added_at": 1, "blake3_hash": audio.digest.to_hex()
        }),
        ..candidate(&database, song)
    };
    let song_checkpoint = publish(&database, binding, &song_candidate);
    let playlist = PlaylistId::new();
    let member = PlaylistItemId::new();
    let playlist_candidate = MutationCandidate {
        origin_seq: 2,
        previous_mutation_id: Some(song_candidate.mutation_id),
        object: ObjectKey::Playlist(playlist),
        payload: serde_json::json!({
            "playlist_uuid": playlist, "display_name": "Initial", "created_at": 2,
            "members": [{"song_uuid":song,"member_uuid":member,"position":0,"added_at":5}],
            "hlc": {"wall_secs": 2, "counter": 0}
        }),
        ..candidate(&database, song)
    };
    let _playlist_checkpoint = publish(&database, binding, &playlist_candidate);
    let (a, generation) = authorize(&database, binding, "stats");
    let b = DeviceId::new();
    database
        .authorize_sync_peer(binding, b, "stats-b".into(), "vault-stats-b".into())
        .unwrap();
    let stats_checkpoint = publish(&database, binding, &play_count(&database, song, a, 4));
    let final_checkpoint = publish_sparse_stats(
        &database,
        binding,
        &play_count(&database, song, b, 7),
        stats_checkpoint,
    );
    let genesis = read_snapshot(&database, binding);
    assert_eq!(genesis.checkpoint, final_checkpoint);
    assert_eq!(count_rows(&database, "sync_commits"), 4);

    // The second stats author has no progress report; revoke it so it no
    // longer pins the watermark.
    database.revoke_sync_peer(b).unwrap();
    report(&database, root, a, generation, final_checkpoint);
    database.set_host_log_truncation(true).unwrap();
    let reclaimed = database.truncate_host_log(binding).unwrap().unwrap();
    assert_eq!(reclaimed, final_checkpoint);
    assert_eq!(count_rows(&database, "sync_commits"), 0);
    let from_baseline = read_snapshot(&database, binding);
    assert_eq!(from_baseline.checkpoint, genesis.checkpoint);
    assert_eq!(from_baseline.records, genesis.records);
    assert_eq!(
        song_checkpoint.binding, final_checkpoint.binding,
        "fixture sanity"
    );
}
