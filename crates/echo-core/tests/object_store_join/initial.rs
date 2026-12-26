#![allow(clippy::too_many_lines, clippy::missing_panics_doc)]
use super::*;

#[test]
fn initial_publish_resumes_after_restart_without_reuploading_batches() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0x1100);
    let writer = Uuid::from_u128(0x1101);
    let head = seed_initial_head(&store, library, writer);
    let counting = CountingStore::new(&store);
    let a = device(0x1200, writer.as_u128());
    let songs: Vec<_> = (0..4u128)
        .map(|index| {
            (
                Uuid::from_u128(0x1300 + index),
                format!("media/init-{index}.flac"),
                format!("init-audio-{index}").into_bytes(),
            )
        })
        .collect();
    let evidence = local_seed(&a, &songs);
    let status = initial(&a, &counting, 2).start(&evidence).unwrap();
    assert_eq!(status.pending_songs, 4);
    let first = initial(&a, &counting, 2).publish_batch(&evidence).unwrap();
    assert!(first.published);
    assert_eq!(first.songs, 2);
    assert_eq!(counting.creates(), 2);
    let first_pub = counting.publications();
    let restarted = initial(&a, &counting, 2);
    assert_eq!(restarted.status(&evidence).unwrap().published_songs, 2);
    let second = restarted.publish_batch(&evidence).unwrap();
    assert!(second.published);
    assert_eq!(second.songs, 2);
    assert_eq!(counting.creates(), 4);
    assert_eq!(counting.publications(), first_pub + 1);
    let done = restarted.finish(&evidence).unwrap();
    assert!(done.complete);
    assert_eq!(done.mode, Mode::Normal);
    assert_eq!(done.remote_version, head.version + 3);
    assert_eq!(counting.creates(), 4);
    assert_eq!(remote_songs(&store), 4);
}

#[test]
fn another_device_cannot_take_over_initial_publish_and_keeps_local_edits() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0x2100);
    let writer = Uuid::from_u128(0x2101);
    seed_initial_head(&store, library, writer);
    let counting = CountingStore::new(&store);
    let a = device(0x2200, writer.as_u128());
    let songs: Vec<_> = (0..2u128)
        .map(|index| {
            (
                Uuid::from_u128(0x2300 + index),
                format!("media/a-{index}.flac"),
                format!("shared-audio-{index}").into_bytes(),
            )
        })
        .collect();
    let a_evidence = local_seed(&a, &songs);
    initial(&a, &counting, 1).start(&a_evidence).unwrap();
    let first = initial(&a, &counting, 1)
        .publish_batch(&a_evidence)
        .unwrap();
    assert!(first.published);

    let b = device(0x2400, 0x2401);
    let b_bytes = songs[0].2.clone();
    let b_evidence = local_seed(
        &b,
        &[(Uuid::from_u128(0x2500), "media/b-same.flac".into(), b_bytes)],
    );
    local_favorite(&b, Uuid::from_u128(0x2500));
    assert!(matches!(
        initial(&b, &counting, 1).start(&b_evidence),
        Err(JoinError::NotInitialOwner)
    ));
    let preview = join(&b, &counting)
        .preview(&b_evidence, &options())
        .unwrap();
    assert!(preview.awaiting_initial_completion);
    assert_eq!(preview.reuse.items, 1);
    assert_eq!(preview.upload.items, 0);
    assert_eq!(preview.download.items, 0);
    assert!(preview
        .pending
        .contains(&JoinPending::AwaitInitialCompletion));
    assert!(matches!(
        join(&b, &counting).confirm(&preview, &b_evidence, &options()),
        Err(JoinError::InitialIncomplete)
    ));
    assert!(b
        .control
        .read_record(
            b.root,
            RecordKind::Favorite,
            &Uuid::from_u128(0x2500).to_string()
        )
        .unwrap()
        .is_some());
    assert!(b
        .control
        .read_record(
            b.root,
            RecordKind::Song,
            &Uuid::from_u128(0x2500).to_string(),
        )
        .unwrap()
        .is_some());
    assert!(b.files.get(b.root, "media/b-same.flac").is_some());
}

#[test]
fn initial_scope_updates_after_replacement_and_finalized_deletion() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0x3100);
    let writer = Uuid::from_u128(0x3101);
    seed_initial_head(&store, library, writer);
    let counting = CountingStore::new(&store);
    let a = device(0x3200, writer.as_u128());
    let mut songs = Vec::new();
    for index in 0..4u128 {
        songs.push((
            Uuid::from_u128(0x3300 + index),
            format!("media/scope-{index}.flac"),
            format!("scope-audio-{index}").into_bytes(),
        ));
    }
    let evidence = local_seed(&a, &songs);
    initial(&a, &counting, 2).start(&evidence).unwrap();
    let first = initial(&a, &counting, 2).publish_batch(&evidence).unwrap();
    assert!(first.published);
    assert_eq!(first.songs, 2);
    let catalog = Catalog::load(&store).unwrap();
    let remote_ids: BTreeSet<Uuid> = catalog
        .records()
        .filter_map(|record| match record {
            Record::Song { song_id, .. } => Some(*song_id),
            _ => None,
        })
        .collect();
    let published: Vec<Uuid> = songs
        .iter()
        .map(|(id, _, _)| *id)
        .filter(|id| remote_ids.contains(id))
        .collect();
    let unpublished: Vec<Uuid> = songs
        .iter()
        .map(|(id, _, _)| *id)
        .filter(|id| !remote_ids.contains(id))
        .collect();
    let published_replace = published[0];
    let replace_unpublished = unpublished[0];
    let delete_unpublished = unpublished[1];
    local_favorite(&a, delete_unpublished);
    let published_old = audio(
        &songs
            .iter()
            .find(|(id, _, _)| *id == published_replace)
            .unwrap()
            .2,
    );
    local_replace_song(
        &a,
        published_replace,
        &format!("media/replaced-pub-{published_replace}.flac"),
        b"published-replaced-audio",
    );
    local_replace_song(
        &a,
        replace_unpublished,
        &format!("media/replaced-{replace_unpublished}.flac"),
        b"unpublished-replaced-audio",
    );
    local_tombstone_song(&a, delete_unpublished);
    let new_song = Uuid::from_u128(0x33ff);
    a.files
        .put(a.root, "media/new-after-start.flac", b"new-after-start");
    a.control
        .apply(&song_batch(
            a.local,
            &[song_record(
                new_song,
                "media/new-after-start.flac",
                b"new-after-start",
            )],
        ))
        .unwrap();

    let mut updated = evidence;
    updated.verified.remove(&delete_unpublished);
    updated
        .verified
        .insert(published_replace, audio(b"published-replaced-audio"));
    updated
        .verified
        .insert(replace_unpublished, audio(b"unpublished-replaced-audio"));
    updated.verified.insert(new_song, audio(b"new-after-start"));
    let evidence = updated;
    let preview = initial(&a, &counting, 2).scope_preview(&evidence).unwrap();
    assert_eq!(preview.scope_version, 1);
    assert!(preview.changes.iter().any(|change| matches!(
        change,
        echo_core::application::object_store::join::ScopeChange::Replaced {
            local,
            published: true,
            ..
        } if *local == published_replace
    )));
    assert!(preview.changes.iter().any(|change| matches!(
        change,
        echo_core::application::object_store::join::ScopeChange::Replaced {
            local,
            published: false,
            ..
        } if *local == replace_unpublished
    )));
    assert!(preview.changes.iter().any(|change| matches!(
        change,
        echo_core::application::object_store::join::ScopeChange::Deleted {
            local,
            published: false,
            ..
        } if *local == delete_unpublished
    )));
    assert!(preview
        .dependents
        .iter()
        .any(|dep| dep.song == delete_unpublished));
    assert_eq!(preview.deferred_new, 1);
    assert!(preview.unreadable.is_empty());

    let before = Catalog::load(&store).unwrap().snapshot().head.clone();
    let status = initial(&a, &counting, 2)
        .confirm_scope(&preview, &evidence)
        .unwrap();
    assert_eq!(status.scope_version, 2);
    let after = Catalog::load(&store).unwrap().snapshot().head.clone();
    assert_eq!(after.initial_publish.scope_version, 2);
    assert_eq!(after.version, before.version + 1);
    assert_eq!(after.generation, before.generation);
    assert_eq!(after.initial_publish.writer_id, writer);
    let catalog = Catalog::load(&store).unwrap();
    let published_now: Option<Audio> = catalog.records().find_map(|record| match record {
        Record::Song { song_id, audio, .. } if *song_id == published_replace => Some(Audio {
            digest: *audio,
            byte_len: 0,
        }),
        _ => None,
    });
    assert_eq!(published_now.map(|a| a.digest), Some(published_old.digest));

    // Old preview is stale once scope version advanced.
    assert!(matches!(
        initial(&a, &counting, 2).confirm_scope(&preview, &evidence),
        Err(JoinError::Stale(_))
    ));
    let after_preview = initial(&a, &counting, 2).scope_preview(&evidence).unwrap();
    assert!(after_preview.changes.is_empty());
    assert_eq!(after_preview.deferred_new, 1);

    // Remaining ready items can publish; deleted unpublished item is not
    // uploaded and its unresolved favorite keeps first publication incomplete.
    let mut published_any = false;
    for _ in 0..3 {
        let outcome = initial(&a, &counting, 2).publish_batch(&evidence).unwrap();
        if outcome.published {
            published_any = true;
        } else {
            break;
        }
    }
    assert!(published_any);
    let status = initial(&a, &counting, 2).finish(&evidence).unwrap();
    assert!(!status.complete);
    assert!(status.pending_dependents > 0);
    let catalog = Catalog::load(&store).unwrap();
    assert!(!catalog.records().any(
        |record| matches!(record, Record::Song { song_id, .. } if *song_id == delete_unpublished)
    ));
    assert!(!catalog
        .records()
        .any(|record| matches!(record, Record::Song { song_id, .. } if *song_id == new_song)));
}

#[test]
fn t01_initial_batching_defers_link_until_completion_and_preserves_edits() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0x8100);
    let writer = Uuid::from_u128(0x8101);
    seed_initial_head(&store, library, writer);
    let counting = CountingStore::new(&store);
    let a = device(0x8200, writer.as_u128());
    let shared_audio = b"same-audio-for-two-initial-songs";
    let g1 = Uuid::from_u128(0x8300);
    let g2 = Uuid::from_u128(0x8301);
    let a_evidence = local_seed(
        &a,
        &[
            (g1, "media/g1.flac".into(), shared_audio.to_vec()),
            (g2, "media/g2.flac".into(), shared_audio.to_vec()),
        ],
    );
    initial(&a, &counting, 1).start(&a_evidence).unwrap();
    let first = initial(&a, &counting, 1)
        .publish_batch(&a_evidence)
        .unwrap();
    assert_eq!(first.songs, 1);

    let b = device(0x8400, 0x8401);
    let w = Uuid::from_u128(0x8500);
    let b_evidence = local_seed(&b, &[(w, "media/w.flac".into(), shared_audio.to_vec())]);
    let playlist = Uuid::from_u128(0x8501);
    local_playlist(&b, playlist, "keep-me");
    let preview = join(&b, &counting)
        .preview(&b_evidence, &options())
        .unwrap();
    assert!(preview.awaiting_initial_completion);
    assert_eq!(preview.reuse.items, 1);
    assert!(preview.links.is_empty());
    assert!(preview.uploads.is_empty());
    assert!(preview.downloads.is_empty());
    assert!(matches!(
        join(&b, &counting).confirm(&preview, &b_evidence, &options()),
        Err(JoinError::InitialIncomplete)
    ));
    assert!(b
        .control
        .read_record(b.root, RecordKind::Playlist, &playlist.to_string())
        .unwrap()
        .is_some());

    // Completing the second batch makes the audio candidate ambiguous.
    let second = initial(&a, &counting, 1)
        .publish_batch(&a_evidence)
        .unwrap();
    assert_eq!(second.songs, 1);
    initial(&a, &counting, 1).finish(&a_evidence).unwrap();
    let preview = join(&b, &counting)
        .preview(&b_evidence, &options())
        .unwrap();
    assert!(!preview.awaiting_initial_completion);
    assert!(preview.conflicts.iter().any(|conflict| matches!(
        conflict,
        JoinConflict::AmbiguousAudio { local, remote, .. }
            if local == &vec![w] && remote.len() == 2
    )));
    assert!(preview.links.is_empty());
    assert!(matches!(
        join(&b, &counting).confirm(&preview, &b_evidence, &options()),
        Err(JoinError::ReviewRequired)
    ));
    assert!(b
        .control
        .read_record(b.root, RecordKind::Playlist, &playlist.to_string())
        .unwrap()
        .is_some());
    assert_eq!(local_control_songs(&b), 1);

    // A unique candidate after completion still requires an explicit preview.
    let store2 = MemoryStore::default();
    seed_initial_head(&store2, Uuid::from_u128(0x8600), Uuid::from_u128(0x8601));
    let counting2 = CountingStore::new(&store2);
    let owner = device(0x8700, 0x8601);
    let unique_audio = b"unique-after-completion";
    let g = Uuid::from_u128(0x8900);
    let owner_evidence = local_seed(
        &owner,
        &[(g, "media/g-unique.flac".into(), unique_audio.to_vec())],
    );
    initial(&owner, &counting2, 1)
        .start(&owner_evidence)
        .unwrap();

    let joiner = device(0x8800, 0x8801);
    let w2 = Uuid::from_u128(0x8a00);
    let joiner_evidence = local_seed(
        &joiner,
        &[(w2, "media/w-unique.flac".into(), unique_audio.to_vec())],
    );
    local_favorite(&joiner, w2);
    let preview = join(&joiner, &counting2)
        .preview(&joiner_evidence, &options())
        .unwrap();
    assert!(preview.awaiting_initial_completion);
    assert!(preview.links.is_empty());
    assert!(matches!(
        join(&joiner, &counting2).confirm(&preview, &joiner_evidence, &options()),
        Err(JoinError::InitialIncomplete)
    ));
    let published = initial(&owner, &counting2, 1)
        .publish_batch(&owner_evidence)
        .unwrap();
    assert_eq!(published.songs, 1);
    initial(&owner, &counting2, 1)
        .finish(&owner_evidence)
        .unwrap();
    let preview = join(&joiner, &counting2)
        .preview(&joiner_evidence, &options())
        .unwrap();
    assert!(!preview.awaiting_initial_completion);
    assert!(preview.conflicts.is_empty());
    assert_eq!(preview.reuse.items, 1);
    assert_eq!(preview.links.len(), 1);
    assert!(preview.links[0].local == w2 && preview.links[0].shared == g);
    let outcome = join(&joiner, &counting2)
        .confirm(&preview, &joiner_evidence, &options())
        .unwrap();
    assert!(outcome.complete);
    assert_eq!(outcome.links, 1);
    assert!(joiner
        .control
        .read_record(joiner.root, RecordKind::Favorite, &w2.to_string(),)
        .unwrap()
        .is_some());
}
