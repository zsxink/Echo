//! Historical indexes and data pages share a key grammar but have different
//! wire limits. The inventory and locked preflight must enforce both.
use super::{fresh_store, playlist, Cleanup, CleanupOptions, FakeMaintenance};
use echo_core::application::object_store::maintenance::{CleanupSelection, StopReason};
use echo_core::domain::object_store::maintenance::validate_page_payload;
use echo_core::domain::object_store::{
    DataPage, Document, Kind, PageRange, PageRef, ProtocolError, TypeIndex, FORMAT_VERSION,
    MAX_INDEX_BYTES, MAX_PAGES_PER_SLOT, MAX_PAGE_BYTES,
};
use uuid::Uuid;

fn large_index() -> Vec<u8> {
    let ranges = (1..=MAX_PAGES_PER_SLOT)
        .map(|i| {
            let digest = format!("{i:064x}").parse().unwrap();
            PageRange {
                first: digest,
                last: digest,
                page: PageRef::new(Uuid::from_u128(1), Uuid::from_u128(i as u128), b"page"),
            }
        })
        .collect();
    let bytes = TypeIndex {
        format_version: FORMAT_VERSION,
        kind: Kind::Playlist,
        ranges,
    }
    .encode()
    .unwrap();
    assert!(bytes.len() > MAX_PAGE_BYTES && bytes.len() < MAX_INDEX_BYTES);
    bytes
}

#[test]
fn historical_index_larger_than_a_data_page_can_be_previewed_and_reclaimed() {
    let (store, _) = fresh_store();
    let fake = FakeMaintenance::new(&store);
    let bytes = large_index();
    let key = PageRef::new(Uuid::from_u128(2), Uuid::from_u128(3), &bytes).key;
    fake.put(&key, &bytes, Some(100));
    let cleanup = Cleanup {
        version: &store,
        store: &fake,
        options: &CleanupOptions::new(1_000),
    };
    let preview = cleanup.preview().unwrap();
    assert!(preview.complete, "{:?}", preview.failure);
    assert_eq!(preview.costs.historical_pages.bytes, bytes.len() as u64);
    assert_eq!(preview.candidates.len(), 1);
    assert_eq!(preview.candidates[0].key, key);
    let result = cleanup
        .confirm(&preview, &CleanupSelection::AllReclaimable)
        .unwrap();
    assert_eq!(result.stop, StopReason::Completed);
    assert_eq!(fake.deleted().len(), 1);
    assert_eq!(fake.deleted()[0].0, key);
}

#[test]
fn historical_pages_obey_their_own_wire_limit_and_block_all_deletes_on_overflow() {
    let record = playlist(1, "old");
    let page = DataPage {
        format_version: FORMAT_VERSION,
        kind: Kind::Playlist,
        slot: record.key().slot(),
        records: vec![record],
    };
    for (mut bytes, limit) in [
        (page.encode().unwrap(), MAX_PAGE_BYTES),
        (large_index(), MAX_INDEX_BYTES),
    ] {
        // Trailing JSON whitespace changes only length, not the decoded object.
        bytes.resize(limit, b' ');
        validate_page_payload(&bytes).unwrap();
        bytes.push(b' ');
        assert_eq!(validate_page_payload(&bytes), Err(ProtocolError::Capacity));
        let (store, _) = fresh_store();
        let fake = FakeMaintenance::new(&store);
        let key = PageRef::new(Uuid::from_u128(2), Uuid::from_u128(3), &bytes).key;
        fake.put(&key, &bytes, Some(100));
        fake.put("probe/other", b"other", Some(100));
        let cleanup = Cleanup {
            version: &store,
            store: &fake,
            options: &CleanupOptions::new(1_000),
        };
        let preview = cleanup.preview().unwrap();
        assert!(!preview.complete);
        assert!(preview.failure.is_some());
        assert!(preview.candidates.is_empty());
        assert!(cleanup
            .confirm(&preview, &CleanupSelection::AllReclaimable)
            .is_err());
        assert!(fake.deleted().is_empty());
    }
}
