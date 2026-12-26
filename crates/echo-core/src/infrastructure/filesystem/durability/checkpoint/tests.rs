//! The compaction and the validation hold one copy of the library, not two.
use super::*;
use crate::domain::ids::Revision;
use crate::domain::library::durability::{ChangeOrigin, LibraryCommit};
use crate::domain::library::{DeviceId, HybridLogicalClock, PlaylistRecord, PortableRecord};

/// The heap address of a fact's payload.
///
/// A move keeps the address, a copy takes a new one.
fn payload_address(envelope: &PortableRecordEnvelope) -> *const u8 {
    match envelope.record() {
        PortableRecord::Playlist(playlist) => playlist.display_name.as_ptr(),
        _ => std::ptr::null(),
    }
}

/// A replay that carries one playlist fact.
fn replay_with_one_playlist(library: LibraryId) -> LibraryReplay {
    let record = PortableRecordEnvelope::new(
        PortableRecord::Playlist(PlaylistRecord {
            playlist_uuid: uuid::Uuid::new_v4(),
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::new(),
            hlc: HybridLogicalClock::default(),
            display_name: "the only playlist".to_owned(),
            created_at: None,
            cover_asset: None,
        }),
        None,
    )
    .unwrap();
    let batch = LibraryBatch::new(
        uuid::Uuid::new_v4(),
        library,
        ChangeOrigin::LocalEdit,
        vec![record],
    );
    LibraryReplay {
        checkpoint: None,
        commits: vec![LibraryCommit {
            batch,
            library_commit_seq: 1,
            predecessor_digest: None,
            digest: "0".repeat(64),
        }],
    }
}

#[test]
fn a_compaction_moves_the_merged_facts_into_the_checkpoint() {
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let replay = replay_with_one_playlist(library);

    let contents = Contents::merge(&replay, None).unwrap();
    assert_eq!(
        contents.records.len(),
        1,
        "the merged facts are the library"
    );
    let key = contents
        .records
        .keys()
        .next()
        .expect("the merged facts")
        .clone();
    let merged_address = payload_address(&contents.records[&key]);

    let checkpoint = contents.into_checkpoint(library, 1, "0".repeat(64));
    let checkpoint_address = payload_address(
        checkpoint
            .records
            .first()
            .expect("the checkpoint holds the merged fact"),
    );

    assert_eq!(
        merged_address, checkpoint_address,
        "the compaction must move the merged facts into the checkpoint instead of copying them"
    );
}

#[test]
fn the_checkpoint_validation_does_not_build_an_intermediate_copy_of_the_library() {
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let replay = replay_with_one_playlist(library);
    let contents = Contents::merge(&replay, None).unwrap();
    let checkpoint = contents.into_checkpoint(library, 1, "0".repeat(64));

    let before = crate::domain::library::durability::validation_counter::validated_batches();
    checkpoint.validate().unwrap();
    assert_eq!(
        crate::domain::library::durability::validation_counter::validated_batches(),
        before,
        "the validation must read the image in place instead of building a batch that holds a second copy"
    );
}
