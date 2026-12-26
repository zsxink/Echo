//! OS-02. Identity and evidence changes, initialization and cover transfer.
use super::*;
use echo_core::application::ports::LibraryAssetPort;

const LIB: Uuid = Uuid::from_u128(900);
const OWNER: Uuid = Uuid::from_u128(901);
const ID: Uuid = Uuid::from_u128(902);
const LIST: Uuid = Uuid::from_u128(903);
const COVER: &[u8] = b"test-cover";

fn covered_playlist(d: &Device, id: Uuid, asset: &[u8], declared: u64) {
    let playlist = PlaylistRecord {
        playlist_uuid: id,
        revision: Revision::INITIAL,
        updated_by_device_id: DeviceId::from_uuid(d.writer_id),
        hlc: HybridLogicalClock::new(2, 0),
        display_name: format!("list-{}", id.as_u128()),
        created_at: Some(1),
        cover_asset: Some(PortableAssetReference {
            content_hash: Digest::of(asset).to_string(),
            byte_len: declared,
            mime: "image/png".into(),
        }),
    };
    d.control
        .apply(&LibraryBatch::new(
            Uuid::new_v4(),
            d.local,
            ChangeOrigin::LocalEdit,
            vec![envelope(PortableRecord::Playlist(playlist))],
        ))
        .unwrap();
}

fn source(d: &Device) -> Evidence {
    local_seed(d, &[(ID, "media/test.flac".into(), b"audio".to_vec())])
}

#[test]
fn bootstrap_reconciles_lost_responses_and_resumes_a_frozen_batch() {
    let store = MemoryStore::default();
    let counting = CountingStore::new(&store);
    let d = device(20, OWNER.as_u128());
    let evidence = source(&d);
    let sender = initial(&d, &counting, 1);
    store.0.lock().unwrap().lose_response = true;
    let status = sender.start(&evidence).unwrap();
    assert_eq!(sender.start(&evidence).unwrap(), status);
    assert!(!sender.finish(&evidence).unwrap().complete);
    let preview = sender.scope_preview(&evidence).unwrap();
    assert_eq!(sender.confirm_scope(&preview, &evidence).unwrap(), status);
    assert!(matches!(
        sender.confirm_scope(&preview, &Evidence::default()),
        Err(JoinError::Stale(StaleReason::Evidence))
    ));
    *counting.next_publish_error.lock().unwrap() =
        Some(echo_core::application::ports::object_store::StoreError::Unavailable);
    assert!(sender.publish_batch(&evidence).is_err());
    assert!(matches!(
        sender.finish(&evidence),
        Err(JoinError::UnconfirmedBatch)
    ));
    let restarted = initial(&d, &counting, 1);
    let next = restarted.publish_batch(&evidence).unwrap();
    assert!(!next.published);
    assert_eq!(counting.creates(), 1);
    let complete = restarted.finish(&evidence).unwrap();
    assert!(complete.complete);
    assert_eq!(restarted.finish(&evidence).unwrap(), complete);
    let no_op = restarted.publish_batch(&evidence).unwrap();
    assert!(!no_op.published);
    assert_eq!(no_op.records, 0);
}

#[test]
fn partial_preview_keeps_missing_and_uncertain_songs_separate_and_is_read_only() {
    let store = MemoryStore::default();
    let counting = CountingStore::new(&store);
    let first = device(20, OWNER.as_u128());
    let proof = source(&first);
    let sender = initial(&first, &counting, 1);
    sender.start(&proof).unwrap();
    first.files.remove(first.root, "media/test.flac");
    let paused = sender.publish_batch(&proof).unwrap();
    assert_eq!(paused.paused, vec![ID]);
    assert!(!paused.published);
    first.files.put(first.root, "media/test.flac", b"audio");
    sender.publish_batch(&proof).unwrap();
    counting.reset();
    let d = device(22, 23);
    let empty = join(&d, &counting)
        .preview(&Evidence::default(), &options())
        .unwrap();
    assert!(!empty.has_existing_local_songs());
    assert!(empty.awaiting_initial_completion);
    assert_eq!(empty.download.items, 1);
    source(&d);
    for provenance in [Provenance::LocalLibrary, Provenance::UnverifiedBackup] {
        let opts = JoinOptions {
            provenance,
            ..options()
        };
        for uncertain in [true, false] {
            let mut evidence = Evidence::default();
            let expected = if uncertain {
                evidence.uncertain.insert(ID);
                JoinPending::UncertainLocalOriginal { local: ID }
            } else {
                JoinPending::MissingLocalOriginal { local: ID }
            };
            let preview = join(&d, &counting).preview(&evidence, &opts).unwrap();
            assert!(preview.has_existing_local_songs());
            assert!(preview.pending.contains(&expected));
            assert_eq!(preview.upload.items, 0);
        }
    }
    assert_eq!(counting.publications(), 0);
    assert_eq!(counting.creates(), 0);
}

#[test]
fn simultaneous_uuid_digest_and_tombstone_conflicts_prevent_automatic_join() {
    let store = MemoryStore::default();
    let counting = CountingStore::new(&store);
    let gone = Uuid::from_u128(201);
    let mismatched = Uuid::from_u128(202);
    let shared = Uuid::from_u128(203);
    seed_remote_songs(
        &store,
        LIB,
        OWNER,
        &[
            (ID, b"old".to_vec(), "old.flac".into()),
            (mismatched, b"length".to_vec(), "length.flac".into()),
            (shared, b"copies".to_vec(), "copies.flac".into()),
        ],
        &[gone],
    );
    let d = device(10, 11);
    let mut evidence = local_seed(
        &d,
        &[
            (ID, "media/different.flac".into(), b"new".to_vec()),
            (gone, "media/gone.flac".into(), b"gone".to_vec()),
            (mismatched, "media/length.flac".into(), b"length".to_vec()),
            (
                Uuid::from_u128(210),
                "media/one.flac".into(),
                b"copies".to_vec(),
            ),
            (
                Uuid::from_u128(211),
                "media/two.flac".into(),
                b"copies".to_vec(),
            ),
        ],
    );
    evidence.verified.get_mut(&mismatched).unwrap().byte_len += 1;
    let preview = join(&d, &counting).preview(&evidence, &options()).unwrap();
    assert!(preview.has_blocking_conflict());
    assert!(preview
        .conflicts
        .iter()
        .any(|item| matches!(item,JoinConflict::UuidCollision{id,..} if *id==ID)));
    assert!(preview
        .conflicts
        .iter()
        .any(|item| matches!(item,JoinConflict::TerminatedIdentity{shared,..} if *shared==gone)));
    assert!(preview
        .conflicts
        .iter()
        .any(|item| matches!(item, JoinConflict::DigestLengthMismatch { .. })));
    assert_eq!(
        preview
            .conflicts
            .iter()
            .filter(|item| matches!(item, JoinConflict::AmbiguousAudio { .. }))
            .count(),
        1
    );
    assert!(join(&d, &counting)
        .confirm(&preview, &evidence, &options())
        .is_err());
    assert_eq!(counting.publications(), 0);
}

#[test]
fn cover_is_verified_before_both_kinds_of_publication_and_restored_on_an_empty_client() {
    for exclusive in [true, false] {
        let store = MemoryStore::default();
        let counting = CountingStore::new(&store);
        let d = device(20, 21);
        let evidence = source(&d);
        covered_playlist(&d, LIST, COVER, COVER.len() as u64);
        local_member(&d, Uuid::from_u128(704), LIST, ID, 1);
        local_override(&d, ID, "custom", Some("sidecar"));
        if exclusive {
            let sender = initial(&d, &counting, 1);
            sender.start(&evidence).unwrap();
            assert!(matches!(
                sender.publish_batch(&evidence),
                Err(JoinError::SourceUnavailable(LIST))
            ));
            d.control.write_asset(d.root, COVER).unwrap();
            assert!(sender.publish_batch(&evidence).unwrap().published);
            sender.finish(&evidence).unwrap();
        } else {
            seed_remote_songs(&store, LIB, OWNER, &[], &[]);
            d.control.write_asset(d.root, COVER).unwrap();
            let flow = join(&d, &counting);
            let preview = flow.preview(&evidence, &options()).unwrap();
            assert!(
                flow.confirm(&preview, &evidence, &options())
                    .unwrap()
                    .complete
            );
        }
        let catalog = Catalog::load(&store).unwrap();
        let digest = Digest::of(COVER);
        let Some(Record::Resource { resource }) = catalog.get(ObjectKey::resource(digest)) else {
            panic!("missing cover")
        };
        assert_eq!(store.0.lock().unwrap().objects[&resource.key()], COVER);
        assert!(
            matches!(catalog.get(ObjectKey::uuid(Kind::Playlist,LIST)),Some(Record::Playlist{cover:Some(hash),..}) if *hash==digest)
        );
        let receiver = device(40, 41);
        let flow = join(&receiver, &counting);
        let preview = flow.preview(&Evidence::default(), &options()).unwrap();
        let result = flow
            .confirm(&preview, &Evidence::default(), &options())
            .unwrap();
        assert!(result.complete);
        assert!(receiver
            .files
            .contains(receiver.root, &format!("echo/assets/{digest}")));
        assert!(receiver
            .control
            .read_record(receiver.root, RecordKind::Playlist, &LIST.to_string())
            .unwrap()
            .is_some());
        store.0.lock().unwrap().objects.remove(&resource.key());
        let other = device(50, 51);
        let flow = join(&other, &counting);
        let preview = flow.preview(&Evidence::default(), &options()).unwrap();
        let result = flow
            .confirm(&preview, &Evidence::default(), &options())
            .unwrap();
        assert!(!result.complete);
        assert!(result.missing.iter().any(|m| m
            .failure
            .as_ref()
            .is_some_and(|failure| failure.digest == digest)));
    }
}

mod upload_failures {
    use super::*;
    use echo_core::application::ports::object_store::{
        ContentStore, ContentStream, Start, StoreError, StoreResult,
    };
    use std::io::Read;

    struct Reject<'a> {
        store: &'a MemoryStore,
        kind: ResourceKind,
        error: StoreError,
    }

    impl ContentStore for Reject<'_> {
        fn open(&self, resource: &Resource, start: Start<'_>) -> StoreResult<ContentStream> {
            self.store.open(resource, start)
        }

        fn create(&self, resource: &Resource, reader: &mut dyn Read) -> StoreResult<String> {
            if resource.kind == self.kind {
                return Err(self.error);
            }
            self.store.create(resource, reader)
        }
    }

    #[test]
    fn failed_audio_lyrics_or_cover_does_not_publish_a_partial_directory() {
        for exclusive in [true, false] {
            for kind in [
                ResourceKind::Audio,
                ResourceKind::Image,
                ResourceKind::Lyrics,
            ] {
                for error in [StoreError::Invalid, StoreError::Denied] {
                    let store = MemoryStore::default();
                    let counting = CountingStore::new(&store);
                    let d = device(221, OWNER.as_u128());
                    let proof = source(&d);
                    covered_playlist(&d, LIST, COVER, COVER.len() as u64);
                    d.control.write_asset(d.root, COVER).unwrap();
                    local_override(&d, ID, "new", Some("new words"));
                    let broken = Reject {
                        store: &store,
                        kind,
                        error,
                    };
                    let failure = if exclusive {
                        let mut flow = initial(&d, &counting, 1);
                        flow.start(&proof).unwrap();
                        counting.reset();
                        flow.content = &broken;
                        flow.publish_batch(&proof).unwrap_err()
                    } else {
                        seed_remote_songs(&store, LIB, OWNER, &[], &[]);
                        let mut flow = join(&d, &counting);
                        let plan = flow.preview(&proof, &options()).unwrap();
                        flow.content = &broken;
                        flow.confirm(&plan, &proof, &options()).unwrap_err()
                    };
                    if error == StoreError::Invalid {
                        let expected = if kind == ResourceKind::Image {
                            LIST
                        } else {
                            ID
                        };
                        assert!(
                            matches!(failure,JoinError::SourceChanged(id) if id==expected),
                            "{failure:?}"
                        );
                    } else {
                        assert!(
                            matches!(failure, JoinError::Store(StoreError::Denied)),
                            "{failure:?}"
                        );
                    }
                    assert_eq!(counting.publications(), 0);
                    assert_eq!(remote_songs(&store), 0);
                    assert_eq!(d.files.get(d.root, "media/test.flac").unwrap(), b"audio");
                }
            }
        }
    }

    #[test]
    fn reused_asset_references_require_the_same_length_and_type() {
        for exclusive in [true, false] {
            let store = MemoryStore::default();
            let counting = CountingStore::new(&store);
            let d = device(221, OWNER.as_u128());
            let proof = source(&d);
            d.control.write_asset(d.root, COVER).unwrap();
            covered_playlist(&d, LIST, COVER, COVER.len() as u64 + 1);
            let error = if exclusive {
                let flow = initial(&d, &counting, 1);
                flow.start(&proof).unwrap();
                flow.publish_batch(&proof).unwrap_err()
            } else {
                seed_remote_songs(&store, LIB, OWNER, &[], &[]);
                let flow = join(&d, &counting);
                let plan = flow.preview(&proof, &options()).unwrap();
                flow.confirm(&plan, &proof, &options()).unwrap_err()
            };
            assert!(matches!(error, JoinError::SourceChanged(LIST)));
            assert_eq!(remote_songs(&store), 0);
        }
    }
}

#[test]
fn scope_replacement_is_committed_only_after_a_confirmed_root_change() {
    use echo_core::application::ports::object_store::StoreError;
    let store = MemoryStore::default();
    let counting = CountingStore::new(&store);
    let d = device(311, OWNER.as_u128());
    let mut proof = source(&d);
    let sender = initial(&d, &counting, 1);
    let status = sender.start(&proof).unwrap();
    local_replace_song(&d, ID, "media/changed.flac", b"new audio");
    proof.verified.insert(ID, audio(b"new audio"));
    let preview = sender.scope_preview(&proof).unwrap();
    assert_eq!(preview.changes.len(), 1);
    for fault in [StoreError::Denied, StoreError::Changed, StoreError::Unknown] {
        *counting.next_publish_error.lock().unwrap() = Some(fault);
        let error = sender.confirm_scope(&preview, &proof).unwrap_err();
        if fault == StoreError::Changed {
            assert!(matches!(error, JoinError::Stale(StaleReason::Remote)));
        } else {
            assert!(matches!(error, JoinError::Store(actual) if actual==fault));
        }
        assert_eq!(
            sender.status(&proof).unwrap().scope_version,
            status.scope_version
        );
    }
    store.0.lock().unwrap().lose_response = true;
    let updated = sender.confirm_scope(&preview, &proof).unwrap();
    assert_eq!(updated.scope_version, status.scope_version + 1);
    assert!(sender.scope_preview(&proof).unwrap().changes.is_empty());
    assert!(sender.publish_batch(&proof).unwrap().published);
    assert!(sender.finish(&proof).unwrap().complete);
    assert_eq!(counting.creates(), 1);
}

#[test]
fn untrusted_backup_keeps_missing_and_uncertain_local_files_and_path_conflicts_distinct() {
    let store = MemoryStore::default();
    let counting = CountingStore::new(&store);
    let d = device(314, 315);
    let remote = Uuid::from_u128(400);
    let missing = Uuid::from_u128(401);
    let uncertain = Uuid::from_u128(402);
    let proof = local_seed(
        &d,
        &[
            (missing, "media/shared.flac".into(), b"local".to_vec()),
            (
                uncertain,
                "media/uncertain.flac".into(),
                b"uncertain".to_vec(),
            ),
        ],
    );
    seed_remote_songs(
        &store,
        LIB,
        OWNER,
        &[(remote, b"remote".to_vec(), "shared.flac".into())],
        &[],
    );
    let mut proof = proof;
    proof.verified.clear();
    proof.uncertain.insert(uncertain);
    let opts = JoinOptions {
        provenance: Provenance::UnverifiedBackup,
        ..options()
    };
    let flow = join(&d, &counting);
    let plan = flow.preview(&proof, &opts).unwrap();
    assert!(plan
        .pending
        .contains(&JoinPending::MissingLocalOriginal { local: missing }));
    assert!(plan
        .pending
        .contains(&JoinPending::UncertainLocalOriginal { local: uncertain }));
    assert!(plan
        .conflicts
        .iter()
        .any(|c| matches!(c, JoinConflict::PathCollision{local:Some(id),..} if *id==missing)));
    assert!(matches!(
        flow.confirm(&plan, &proof, &opts),
        Err(JoinError::ReviewRequired)
    ));
    assert_eq!(counting.publications(), 0);
}

#[test]
fn interrupted_join_resumes_the_frozen_request_and_never_reuses_another_library() {
    use echo_core::application::ports::object_store::StoreError;
    let store = MemoryStore::default();
    let counting = CountingStore::new(&store);
    let d = device(320, 321);
    let proof = source(&d);
    seed_remote_songs(&store, LIB, OWNER, &[], &[]);
    let flow = join(&d, &counting);
    let plan = flow.preview(&proof, &options()).unwrap();
    *counting.next_publish_error.lock().unwrap() = Some(StoreError::Denied);
    assert!(flow.confirm(&plan, &proof, &options()).is_err());
    assert_eq!(remote_songs(&store), 0);
    assert_eq!(counting.creates(), 1);
    let resumed = join(&d, &counting);
    let preview = resumed.preview(&proof, &options()).unwrap();
    assert!(
        resumed
            .confirm(&preview, &proof, &options())
            .unwrap()
            .complete
    );
    assert_eq!(remote_songs(&store), 1);
    assert_eq!(counting.creates(), 1);
    let head = Catalog::load(&store).unwrap().snapshot().head.clone();
    let maintenance = head
        .enter_maintenance(Uuid::new_v4(), MaintenancePurpose::Cleanup)
        .unwrap();
    set_remote_head(&store, maintenance);
    assert!(matches!(
        flow.preview(&proof, &options()),
        Err(JoinError::Invalid(_))
    ));
    let other = MemoryStore::default();
    seed_remote_songs(&other, Uuid::new_v4(), OWNER, &[], &[]);
    let foreign = CountingStore::new(&other);
    assert!(matches!(
        join(&d, &foreign).preview(&proof, &options()),
        Err(JoinError::Invalid(_))
    ));
    assert_eq!(foreign.publications(), 0);
}
