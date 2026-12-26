#![allow(clippy::too_many_lines, clippy::missing_panics_doc)]
use super::*;

#[test]
fn large_merge_counts_cancel_and_origin_next_round() {
    let remote_lib = LibraryId::from_uuid(Uuid::from_u128(0x5001));
    let remote_writer = Uuid::from_u128(0x5002);
    let store = MemoryStore::default();
    let mut remote = Vec::with_capacity(5000);
    for index in 0..5000u128 {
        remote.push((
            Uuid::from_u128(0x1000_0000 + index),
            format!("remote-audio-{index}").into_bytes(),
            format!("seed/{index}.flac"),
        ));
    }
    let remote_head = seed_remote_songs(&store, remote_lib.as_uuid(), remote_writer, &remote, &[]);
    let counting = CountingStore::new(&store);

    let a = device(0x6000, 0x6001);
    let mut a_songs = Vec::with_capacity(5000);
    let mut a_verified = BTreeMap::new();
    for (id, bytes, _) in &remote {
        let path = format!("media/a-{id}.flac");
        a.files.put(a.root, &path, bytes);
        a_verified.insert(*id, audio(bytes));
        a_songs.push((*id, path, bytes.clone()));
    }
    a.control
        .apply(&song_batch(
            a.local,
            &a_songs
                .iter()
                .map(|(id, path, bytes)| song_record(*id, path, bytes))
                .collect::<Vec<_>>(),
        ))
        .unwrap();
    let a_evidence = Evidence {
        verified: a_verified,
        uncertain: BTreeSet::new(),
    };

    let b = device(0x7000, 0x7001);
    let mut b_songs = Vec::with_capacity(4000);
    let mut b_verified = BTreeMap::new();
    for index in 0..4000u128 {
        let bytes = if index < 3500 {
            format!("remote-audio-{index}").into_bytes()
        } else {
            format!("b-unique-{index}").into_bytes()
        };
        let id = Uuid::from_u128(0x2000_0000 + index);
        let path = format!("media/b-{id}.flac");
        b.files.put(b.root, &path, &bytes);
        b_verified.insert(id, audio(&bytes));
        b_songs.push((id, path, bytes));
    }
    b.control
        .apply(&song_batch(
            b.local,
            &b_songs
                .iter()
                .map(|(id, path, bytes)| song_record(*id, path, bytes))
                .collect::<Vec<_>>(),
        ))
        .unwrap();
    let b_evidence = Evidence {
        verified: b_verified,
        uncertain: BTreeSet::new(),
    };

    let preview = join(&b, &counting)
        .preview(&b_evidence, &options())
        .unwrap();
    assert_eq!(preview.reuse.items, 3500);
    assert_eq!(preview.upload.items, 500);
    assert_eq!(preview.download.items, 1500);
    assert_eq!(preview.upload.items, preview.uploads.len());
    assert!(preview.conflicts.is_empty());
    assert!(preview.pending.is_empty());

    // Cancel after preview writes nothing on either side.
    let before_b_seq = b.control.recovered_seq();
    let before_files = b.files.len();
    let before_remote = remote_songs(&store);
    drop(preview);
    assert_eq!(b.control.recovered_seq(), before_b_seq);
    assert_eq!(b.files.len(), before_files);
    assert_eq!(remote_songs(&store), before_remote);

    let preview = join(&b, &counting)
        .preview(&b_evidence, &options())
        .unwrap();
    let uploaded_bytes: u64 = preview.uploads.iter().map(|item| item.audio.byte_len).sum();
    b.files.reset_read_bytes();
    let outcome = join(&b, &counting)
        .confirm(&preview, &b_evidence, &options())
        .unwrap();
    assert_eq!(
        b.files.read_bytes(),
        uploaded_bytes,
        "preflight must not pre-read upload sources; each sent byte is read once"
    );
    assert_eq!(outcome.reused.items, 3500);
    assert_eq!(outcome.uploaded.items, 500);
    assert_eq!(outcome.downloaded.items, 1500);
    assert!(outcome.complete);
    assert_eq!(local_control_songs(&b), 5500);
    assert_eq!(remote_songs(&store), 5500);

    let next = join(&a, &counting)
        .preview(&a_evidence, &options())
        .unwrap();
    assert_eq!(next.reuse.items, 5000);
    assert_eq!(next.upload.items, 0);
    assert_eq!(next.download.items, 500);
    let outcome = join(&a, &counting)
        .confirm(&next, &a_evidence, &options())
        .unwrap();
    assert_eq!(outcome.uploaded.items, 0);
    assert_eq!(outcome.downloaded.items, 500);
    assert!(outcome.complete);
    assert_eq!(local_control_songs(&a), 5500);
    assert_eq!(remote_songs(&store), 5500);
    assert!(outcome.remote_version > remote_head.version);
}

#[test]
fn preview_invalidation_preserves_new_local_edits_and_capacity() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0x4100);
    let writer = Uuid::from_u128(0x4101);
    let remote_bytes = b"remote-only-audio";
    let remote_id = Uuid::from_u128(0x4200);
    seed_remote_songs(
        &store,
        library,
        writer,
        &[(remote_id, remote_bytes.to_vec(), "same.flac".into())],
        &[],
    );
    let counting = CountingStore::new(&store);
    let b = device(0x4300, 0x4301);
    let evidence = Evidence::default();
    let mut opts = JoinOptions {
        provenance: Provenance::LocalLibrary,
        available_bytes: Some(1000),
    };
    let preview = join(&b, &counting).preview(&evidence, &opts).unwrap();
    assert!(preview.fits);
    local_playlist(&b, Uuid::from_u128(0x4400), "local-edit");
    assert!(matches!(
        join(&b, &counting).confirm(&preview, &evidence, &opts),
        Err(JoinError::Stale(StaleReason::Local))
    ));
    assert_eq!(b.control.recovered_seq(), 1);
    assert!(b.files.is_empty());
    assert_eq!(remote_songs(&store), 1);

    let preview = join(&b, &counting).preview(&evidence, &opts).unwrap();
    opts.available_bytes = Some(0);
    assert!(matches!(
        join(&b, &counting).confirm(&preview, &evidence, &opts),
        Err(JoinError::Stale(StaleReason::Capacity))
    ));
    let preview = join(&b, &counting).preview(&evidence, &opts).unwrap();
    assert!(!preview.fits);
    assert_eq!(preview.space_gap(), preview.required_bytes);
    assert!(matches!(
        join(&b, &counting).confirm(&preview, &evidence, &opts),
        Err(JoinError::InsufficientSpace { .. })
    ));
    opts.available_bytes = Some(1000);
    let preview = join(&b, &counting).preview(&evidence, &opts).unwrap();
    assert!(preview.fits);
    let outcome = join(&b, &counting)
        .confirm(&preview, &evidence, &opts)
        .unwrap();
    assert!(outcome.complete);
    assert!(b
        .control
        .read_record(
            b.root,
            RecordKind::Playlist,
            &Uuid::from_u128(0x4400).to_string()
        )
        .unwrap()
        .is_some());
}

#[test]
fn same_name_different_content_downloads_to_safe_new_path() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0x5100);
    let writer = Uuid::from_u128(0x5101);
    let remote_id = Uuid::from_u128(0x5200);
    let remote_bytes = b"remote-same-name-content";
    let remote_head = seed_remote_songs(
        &store,
        library,
        writer,
        &[(remote_id, remote_bytes.to_vec(), "same.flac".into())],
        &[],
    );
    let counting = CountingStore::new(&store);
    let b = device(0x5300, 0x5301);
    let local_id = Uuid::from_u128(0x5400);
    let local_bytes = b"local-same-name-content";
    let evidence = local_seed(
        &b,
        &[(local_id, "media/same.flac".into(), local_bytes.to_vec())],
    );
    let preview = join(&b, &counting).preview(&evidence, &options()).unwrap();
    assert!(preview.conflicts.iter().any(|conflict| matches!(
        conflict,
        JoinConflict::PathCollision { path, local: Some(id), remote } if path == "media/same.flac" && *id == local_id && *remote == remote_id
    )));
    assert_eq!(preview.upload.items, 1);
    assert_eq!(preview.download.items, 1);
    assert_eq!(
        preview.downloads[0].local_path.as_str(),
        "media/same (2).flac"
    );
    assert!(preview.downloads[0].renamed);
    let outcome = join(&b, &counting)
        .confirm(&preview, &evidence, &options())
        .unwrap();
    assert!(outcome.complete);
    assert_eq!(
        b.files.get(b.root, "media/same.flac").as_deref(),
        Some(local_bytes.as_slice())
    );
    assert_eq!(
        b.files.get(b.root, "media/same (2).flac").as_deref(),
        Some(remote_bytes.as_slice())
    );
    assert_eq!(local_control_songs(&b), 2);
    assert_eq!(remote_songs(&store), 2);
    assert!(remote_head.version >= 1);
}

#[test]
fn unverified_backup_requires_review_without_resurrecting_old_ids() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0x6100);
    let writer = Uuid::from_u128(0x6101);
    let shared_bytes = b"backup-shared-audio";
    let remote_id = Uuid::from_u128(0x6200);
    let remote_only = Uuid::from_u128(0x6202);
    let old_tombstone = Uuid::from_u128(0x6201);
    seed_remote_songs(
        &store,
        library,
        writer,
        &[
            (remote_id, shared_bytes.to_vec(), "remote.flac".into()),
            (
                remote_only,
                b"backup-remote-only-audio".to_vec(),
                "remote-only.flac".into(),
            ),
        ],
        &[old_tombstone],
    );
    let counting = CountingStore::new(&store);
    let b = device(0x6300, 0x6301);
    let local_match = Uuid::from_u128(0x6400);
    let local_only = Uuid::from_u128(0x6401);
    let local_old = old_tombstone;
    let evidence = local_seed(
        &b,
        &[
            (
                local_match,
                "media/match.flac".into(),
                shared_bytes.to_vec(),
            ),
            (
                local_only,
                "media/local.flac".into(),
                b"local-only-backup-audio".to_vec(),
            ),
            (
                local_old,
                "media/old.flac".into(),
                b"old-backup-audio".to_vec(),
            ),
        ],
    );
    let opts = JoinOptions {
        provenance: Provenance::UnverifiedBackup,
        available_bytes: None,
    };
    let preview = join(&b, &counting).preview(&evidence, &opts).unwrap();
    assert!(preview.requires_review());
    assert_eq!(preview.upload.items, 0);
    assert_eq!(preview.download.items, 0);
    assert!(preview.links.is_empty());
    assert!(preview.pending.iter().any(|pending| matches!(
        pending,
        JoinPending::UntrustedMatch { local, shared } if *local == local_match && *shared == remote_id
    )));
    assert!(preview.pending.iter().any(|pending| matches!(
        pending,
        JoinPending::UntrustedLocalOnly { local } if *local == local_only
    )));
    assert!(preview.pending.iter().any(|pending| matches!(
        pending,
        JoinPending::UntrustedRemoteOnly { shared } if *shared == remote_only
    )));
    assert!(preview.conflicts.iter().any(|conflict| matches!(
        conflict,
        JoinConflict::TerminatedIdentity { local: Some(id), shared } if *id == local_old && *shared == old_tombstone
    )));
    assert!(matches!(
        join(&b, &counting).confirm(&preview, &evidence, &opts),
        Err(JoinError::ReviewRequired)
    ));
    assert_eq!(remote_songs(&store), 2);
    assert_eq!(local_control_songs(&b), 3);
    assert_eq!(
        b.files.get(b.root, "media/match.flac").as_deref(),
        Some(shared_bytes.as_slice())
    );
    assert_eq!(
        b.files.get(b.root, "media/local.flac").as_deref(),
        Some(b"local-only-backup-audio".as_slice())
    );
}

#[test]
fn missing_local_original_is_protected_and_blocks_upload() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0x7100);
    let writer = Uuid::from_u128(0x7101);
    let remote_id = Uuid::from_u128(0x7200);
    let remote_bytes = b"remote-present-audio";
    seed_remote_songs(
        &store,
        library,
        writer,
        &[(remote_id, remote_bytes.to_vec(), "remote.flac".into())],
        &[],
    );
    let counting = CountingStore::new(&store);
    let b = device(0x7300, 0x7301);
    let missing_id = Uuid::from_u128(0x7400);
    let local_only = Uuid::from_u128(0x7401);
    let evidence = local_seed(
        &b,
        &[
            (
                missing_id,
                "media/missing.flac".into(),
                b"missing-original-audio".to_vec(),
            ),
            (
                local_only,
                "media/local.flac".into(),
                b"local-upload-audio".to_vec(),
            ),
        ],
    );
    // Remove the original without creating a tombstone or remote deletion.
    b.files.remove(b.root, "media/missing.flac");
    let mut missing_evidence = evidence;
    missing_evidence.verified.remove(&missing_id);
    let preview = join(&b, &counting)
        .preview(&missing_evidence, &options())
        .unwrap();
    assert!(preview
        .pending
        .contains(&JoinPending::MissingLocalOriginal { local: missing_id }));
    assert_eq!(preview.upload.items, 1);
    assert_eq!(preview.download.items, 1);
    let outcome = join(&b, &counting)
        .confirm(&preview, &missing_evidence, &options())
        .unwrap();
    assert!(!outcome.complete);
    assert!(outcome
        .missing
        .iter()
        .any(|item| item.local == Some(missing_id)));
    assert!(b
        .control
        .read_record(b.root, RecordKind::Song, &missing_id.to_string())
        .unwrap()
        .is_some());
    assert!(!b.files.contains(b.root, "media/missing.flac"));
    assert_eq!(remote_songs(&store), 2);
    assert_eq!(local_control_songs(&b), 3);

    // A source removed between preview and confirmation fails before binding
    // or transferring anything.
    let c = device(0x7500, 0x7501);
    let c_song = Uuid::from_u128(0x7600);
    let c_evidence = local_seed(
        &c,
        &[(c_song, "media/vanish.flac".into(), b"vanish-audio".to_vec())],
    );
    let preview = join(&c, &counting)
        .preview(&c_evidence, &options())
        .unwrap();
    assert_eq!(preview.upload.items, 1);
    c.files.remove(c.root, "media/vanish.flac");
    let before_seq = c.control.recovered_seq();
    assert!(matches!(
        join(&c, &counting).confirm(&preview, &c_evidence, &options()),
        Err(JoinError::SourceUnavailable(id)) if id == c_song
    ));
    assert_eq!(c.control.recovered_seq(), before_seq);
}

#[test]
fn preview_invalidation_covers_remote_evidence_and_plan_changes() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0x4500);
    let writer = Uuid::from_u128(0x4501);
    let remote_id = Uuid::from_u128(0x4600);
    seed_remote_songs(
        &store,
        library,
        writer,
        &[(
            remote_id,
            b"remote-invalidation-audio".to_vec(),
            "remote.flac".into(),
        )],
        &[],
    );
    let counting = CountingStore::new(&store);
    let b = device(0x4700, 0x4701);
    let local_id = Uuid::from_u128(0x4800);
    let evidence = local_seed(
        &b,
        &[(
            local_id,
            "media/local-invalidation.flac".into(),
            b"local-invalidation-audio".to_vec(),
        )],
    );
    let opts = options();
    let preview = join(&b, &counting).preview(&evidence, &opts).unwrap();
    let head = Catalog::load(&store).unwrap().snapshot().head.clone();
    set_remote_head(&store, head.next().unwrap());
    assert!(matches!(
        join(&b, &counting).confirm(&preview, &evidence, &opts),
        Err(JoinError::Stale(StaleReason::Remote))
    ));

    let preview = join(&b, &counting).preview(&evidence, &opts).unwrap();
    let mut uncertain = evidence.clone();
    uncertain.verified.remove(&local_id);
    uncertain.uncertain.insert(local_id);
    assert!(matches!(
        join(&b, &counting).confirm(&preview, &uncertain, &opts),
        Err(JoinError::Stale(StaleReason::Evidence))
    ));

    let preview = join(&b, &counting).preview(&evidence, &opts).unwrap();
    let mut review = opts;
    review.provenance = Provenance::UnverifiedBackup;
    assert!(matches!(
        join(&b, &counting).confirm(&preview, &evidence, &review),
        Err(JoinError::Stale(StaleReason::Plan))
    ));

    assert_eq!(b.control.recovered_seq(), 1);
    assert_eq!(b.files.len(), 1);
    assert_eq!(remote_songs(&store), 1);
}
