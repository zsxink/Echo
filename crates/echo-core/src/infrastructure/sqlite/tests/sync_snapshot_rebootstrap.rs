//! A replacement snapshot updates shared deletions and media declarations
//! while preserving independent local objects and pending edits.

use super::*;
use crate::application::ports::LocalSyncQueuePort;
use crate::domain::sync::{ResourceDigest, SharedResourceKind, SharedResourceManifest};

fn tombstone(id: SongId, sequence: u64) -> HostSnapshotRecord {
    let mut record = object(ObjectKey::Song(id), serde_json::json!({"tombstone": true}));
    if let HostSnapshotRecord::Object { version, .. } = &mut record {
        *version = ObjectVersion::from_commit_seq(CommitSeq::from_u64(sequence));
    }
    record
}

#[test]
fn rebootstrap_projects_confirmed_deletes_and_keeps_local_work() {
    let replica = replica();
    let db = &replica.db;
    let shared = SongId::new();
    let unedited = SongId::new();
    let mut initial = replica.page();
    let mut original = song(unedited);
    if let HostSnapshotRecord::Object { version, .. } = &mut original {
        *version = ObjectVersion::from_commit_seq(CommitSeq::from_u64(5));
    }
    initial.records = vec![song(shared), original];
    db.apply_snapshot_page(replica.peer, &initial).unwrap();
    let mut edited = SongRepository::by_id(db, shared).unwrap().unwrap();
    assert_eq!(edited.availability(), SongAvailability::Missing);
    edited.apply_metadata(Some("Local edit".into()), None, None, None);
    SongRepository::upsert(db, &edited).unwrap();
    SongRepository::set_favorite(db, shared, true).unwrap();
    let mut independent = super::super::song(replica.root, "local.flac", "Local", "Artist");
    independent.apply_scan_facts(
        "a".repeat(64),
        17,
        123,
        crate::domain::media::AudioFormat::Flac,
    );
    SongRepository::upsert(db, &independent).unwrap();
    let local_before = SongRepository::by_id(db, independent.id()).unwrap();
    let pending = db.pending_local_mutations(100).unwrap();
    assert!(pending
        .iter()
        .any(|edit| edit.object == ObjectKey::Song(shared)));

    db.prepare_replica_rebootstrap(replica.peer, replica.root, replica.binding)
        .unwrap();
    let mut next = replica.page();
    next.checkpoint.sequence = CommitSeq::from_u64(15);
    next.checkpoint.digest = [15; 32];
    next.records = vec![
        tombstone(shared, 13),
        tombstone(independent.id(), 14),
        tombstone(unedited, 15),
    ];
    db.apply_snapshot_page(replica.peer, &next).unwrap();

    assert_eq!(
        db.replica_checkpoint(replica.peer).unwrap(),
        next.checkpoint
    );
    let deleted = SongRepository::by_id(db, shared).unwrap().unwrap();
    assert_eq!(deleted.availability(), SongAvailability::PendingDelete);
    assert!(!deleted.favorite());
    assert_eq!(
        SongRepository::by_id(db, unedited)
            .unwrap()
            .unwrap()
            .availability(),
        SongAvailability::PendingDelete
    );
    assert_eq!(
        SongRepository::by_id(db, independent.id()).unwrap(),
        local_before
    );
    assert_eq!(db.pending_local_mutations(100).unwrap(), pending);
}

#[test]
fn first_enrollment_tombstone_never_turns_a_local_song_into_a_shared_one() {
    let (_directory, db, root) = database();
    let binding = SyncBinding {
        library_id: LibraryId::new(),
        authority_id: AuthorityId::new(),
        epoch: Epoch::INITIAL,
    };
    let local = super::super::song(root, "first.flac", "First", "Artist");
    SongRepository::upsert(&db, &local).unwrap();
    let original = SongRepository::by_id(&db, local.id()).unwrap();
    db.bind_sync_replica_for_enrollment(binding, root).unwrap();
    let peer = DeviceId::new();
    let mut page = ReplicaSnapshotPage {
        snapshot_token: uuid::Uuid::new_v4().simple().to_string(),
        checkpoint: CommitCheckpoint {
            binding,
            sequence: CommitSeq::from_u64(1),
            digest: [1; 32],
        },
        page_index: 0,
        next_page_index: None,
        records: vec![tombstone(local.id(), 1)],
    };
    db.apply_snapshot_page(peer, &page).unwrap();
    assert_eq!(SongRepository::by_id(&db, local.id()).unwrap(), original);
    db.prepare_replica_rebootstrap(peer, root, binding).unwrap();
    page.snapshot_token = uuid::Uuid::new_v4().simple().to_string();
    page.checkpoint.sequence = CommitSeq::from_u64(2);
    page.checkpoint.digest = [2; 32];
    db.apply_snapshot_page(peer, &page).unwrap();
    assert_eq!(SongRepository::by_id(&db, local.id()).unwrap(), original);
}

fn audio(id: SongId, byte: u8) -> SharedResourceManifest {
    SharedResourceManifest::new(
        SharedResourceKind::Audio,
        ResourceDigest::from_bytes([byte; 32]),
        42,
        "audio/flac".into(),
        &format!("{id}.flac"),
    )
    .unwrap()
}

fn media_page(
    replica: &Replica,
    id: SongId,
    sequence: u8,
    declarations: Vec<SharedResourceManifest>,
) -> ReplicaSnapshotPage {
    let mut page = replica.page();
    page.checkpoint.sequence = CommitSeq::from_u64(u64::from(sequence));
    page.checkpoint.digest = [sequence; 32];
    let mut record = song(id);
    if let HostSnapshotRecord::Object {
        candidate,
        resources,
        version,
    } = &mut record
    {
        *version = ObjectVersion::from_commit_seq(page.checkpoint.sequence);
        candidate.resource_refs.clone_from(&declarations);
        *resources = declarations;
    }
    page.records.push(record);
    page
}

fn current_resources(replica: &Replica, id: SongId) -> Vec<SharedResourceManifest> {
    replica
        .db
        .with_reader(|connection| {
            crate::infrastructure::sqlite::sync::manifests::load(
                connection,
                "song",
                &id.to_string(),
            )
        })
        .unwrap()
}

#[test]
fn rebootstrap_replaces_the_whole_manifest_and_rolls_back_on_invalid_metadata() {
    let replica = replica();
    let db = &replica.db;
    let id = SongId::new();
    let old = audio(id, 2);
    let lyrics = SharedResourceManifest::new(
        SharedResourceKind::LyricsSidecar,
        ResourceDigest::from_bytes([4; 32]),
        18,
        "text/plain".into(),
        &format!("{id}.lrc"),
    )
    .unwrap();
    let first = media_page(&replica, id, 1, vec![old.clone(), lyrics.clone()]);
    db.apply_snapshot_page(replica.peer, &first).unwrap();
    db.prepare_replica_rebootstrap(replica.peer, replica.root, replica.binding)
        .unwrap();

    // The failure occurs after deleting old associations inside the transaction.
    let mut invalid = old.clone();
    invalid.length += 1;
    let failed = media_page(&replica, id, 2, vec![invalid]);
    assert!(db.apply_snapshot_page(replica.peer, &failed).is_err());
    assert_eq!(
        db.replica_checkpoint(replica.peer).unwrap(),
        first.checkpoint
    );
    assert_eq!(current_resources(&replica, id), vec![old, lyrics]);
    assert_eq!(count(db, "sync_resource_refs"), 2);

    let replacement = audio(id, 3);
    let second = media_page(&replica, id, 2, vec![replacement.clone()]);
    db.apply_snapshot_page(replica.peer, &second).unwrap();
    assert_eq!(current_resources(&replica, id), vec![replacement.clone()]);
    assert_eq!(count(db, "sync_resource_refs"), 1);
    let pending = db.pending_remote_resource_sets(replica.root).unwrap();
    assert_eq!(pending[0].1.len(), 1);
    assert_eq!(pending[0].1[0].manifest, replacement);

    db.prepare_replica_rebootstrap(replica.peer, replica.root, replica.binding)
        .unwrap();
    let empty = media_page(&replica, id, 3, vec![]);
    db.apply_snapshot_page(replica.peer, &empty).unwrap();
    assert!(db
        .pending_remote_resource_sets(replica.root)
        .unwrap()
        .is_empty());
    assert!(current_resources(&replica, id).is_empty());
    assert_eq!(count(db, "sync_resource_refs"), 0);
    assert_eq!(
        db.replica_checkpoint(replica.peer).unwrap(),
        empty.checkpoint
    );
}

#[test]
fn rebootstrap_preserves_a_pending_local_resource_overlay() {
    let replica = replica();
    let db = &replica.db;
    let id = SongId::new();
    let first = media_page(&replica, id, 1, vec![audio(id, 1)]);
    db.apply_snapshot_page(replica.peer, &first).unwrap();

    let local = audio(id, 2);
    db.set_local_sync_resources(ObjectKey::Song(id), vec![local.clone()])
        .unwrap();
    let mut edited = SongRepository::by_id(db, id).unwrap().unwrap();
    edited.apply_metadata(Some("Pending song".into()), None, None, None);
    SongRepository::upsert(db, &edited).unwrap();
    let pending = db.pending_local_mutations(100).unwrap();
    assert_eq!(pending[0].resource_refs, vec![local.clone()]);

    db.prepare_replica_rebootstrap(replica.peer, replica.root, replica.binding)
        .unwrap();
    let next = media_page(&replica, id, 2, vec![audio(id, 3)]);
    db.apply_snapshot_page(replica.peer, &next).unwrap();
    assert_eq!(current_resources(&replica, id), vec![local]);
    assert_eq!(count(db, "sync_resource_refs"), 1);
    assert_eq!(db.pending_local_mutations(100).unwrap(), pending);
}
