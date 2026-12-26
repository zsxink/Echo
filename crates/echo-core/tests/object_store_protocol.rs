//! Fixed wire corpus, adjacent head transitions, corruption and v1 limits.
use echo_core::domain::object_store::{
    Claim, ClaimState, DataPage, Digest, Document, Head, Kind, Maintenance, MaintenancePurpose,
    Mode, Outcome, PageRange, PageRef, ProtocolError, Receipt, Record, Resource, ResourceKind,
    TypeIndex, MAX_CLAIM_BYTES, MAX_HEAD_BYTES, MAX_INDEX_BYTES, MAX_PAGES_PER_SLOT,
    MAX_PAGE_BYTES, MAX_RECORD_BYTES, TARGET_PAGE_BYTES,
};
use uuid::Uuid;

macro_rules! sample {
    ($name:literal) => {
        include_bytes!(concat!("fixtures/object_store/", $name, ".json")).as_slice()
    };
}

fn head() -> Head {
    Head::decode(sample!("head")).unwrap()
}

#[test]
fn fixed_documents_round_trip_and_all_ranges_are_verifiable() {
    let root = head();
    assert_eq!(root.encode().unwrap(), sample!("head"));
    assert_eq!(root.receipts[0].result, Outcome::Applied);
    assert_eq!(root.receipts[1].result, Outcome::NotApplied);
    let pages = [
        (sample!("song-index"), sample!("song")),
        (sample!("artist_cover-index"), sample!("artist_cover")),
        (sample!("tombstone-index"), sample!("tombstone")),
        (sample!("resource-index"), sample!("resource")),
    ];
    assert_eq!(root.indexes.len(), pages.len());
    for (entry, (index_bytes, data_bytes)) in root.indexes.iter().zip(pages) {
        let index = entry.page.read::<TypeIndex>(index_bytes).unwrap();
        assert_eq!(index.kind, entry.kind);
        assert_eq!(index.encode().unwrap(), index_bytes);
        let data = index.ranges[0].read(index.kind, data_bytes).unwrap();
        assert_eq!(data.encode().unwrap(), data_bytes);
    }
    for bytes in [sample!("claim"), sample!("completion")] {
        let claim = Claim::decode(bytes).unwrap();
        assert_eq!(claim.encode().unwrap(), bytes);
        assert_eq!(claim.library_id, root.library_id);
    }
}

#[test]
fn head_versions_modes_and_initial_scope_have_independent_lifetimes() {
    let root = Head::initial(Uuid::new_v4(), Uuid::new_v4());
    let mut next = root.next().unwrap();
    next.initial_publish.scope_version += 1;
    root.validate_successor(&next).unwrap();
    assert_eq!(next.version, 2);
    assert_ne!(next.publish_id, root.publish_id);
    assert_ne!(root.next().unwrap().publish_id, next.publish_id);
    assert_eq!(next.resource_space_id, root.resource_space_id);
    for mutation in [
        |r: &mut Head| r.generation += 1,
        |r: &mut Head| r.version += 1,
        |r: &mut Head| r.resource_space_id = Uuid::new_v4(),
        |r: &mut Head| r.initial_publish.writer_id = Uuid::new_v4(),
        |r: &mut Head| r.initial_publish.confirmed_batches += 1,
        |r: &mut Head| r.indexes = head().indexes,
    ] {
        let mut invalid = next.clone();
        mutation(&mut invalid);
        assert!(root.validate_successor(&invalid).is_err());
    }
    next.publish_id = root.publish_id;
    assert!(root.validate_successor(&next).is_err());
    let mut applied = root.next().unwrap();
    applied.initial_publish.confirmed_batches = 1;
    applied.indexes = head().indexes;
    applied.receipts.push(Receipt {
        writer_id: root.initial_publish.writer_id,
        batch_id: 1,
        intent_hash: Digest::of(b"intent"),
        result: Outcome::Applied,
        result_version: 2,
    });
    root.validate_successor(&applied).unwrap();
    applied.receipts[0].result = Outcome::NotApplied;
    assert!(root.validate_successor(&applied).is_err());
    applied.initial_publish.confirmed_batches = 0;
    applied.indexes.clear();
    root.validate_successor(&applied).unwrap();
}

#[test]
fn only_repair_may_replace_the_resource_index_and_all_maintenance_preserves_receipts() {
    let root = head();
    for purpose in [MaintenancePurpose::Cleanup, MaintenancePurpose::Repair] {
        let mut locked = root.next().unwrap();
        locked.mode = Mode::Maintenance;
        locked.maintenance = Some(Maintenance {
            task_id: Uuid::new_v4(),
            purpose,
        });
        root.validate_successor(&locked).unwrap();
        let mut done = locked.next().unwrap();
        done.mode = Mode::Normal;
        done.maintenance = None;
        assert!(locked.validate_successor(&done).is_err());
        done.resource_space_id = Uuid::new_v4();
        locked.validate_successor(&done).unwrap();
        done.indexes[3].page = PageRef::new(done.publish_id, Uuid::new_v4(), b"resource");
        assert_eq!(
            locked.validate_successor(&done).is_ok(),
            purpose == MaintenancePurpose::Repair
        );
        done.indexes[0].page = PageRef::new(done.publish_id, Uuid::new_v4(), b"song");
        assert!(locked.validate_successor(&done).is_err());
        done.indexes.clone_from(&root.indexes);
        done.receipts.pop();
        assert!(locked.validate_successor(&done).is_err());
    }
}

#[test]
fn reject_unknown_duplicate_or_private_fields_and_unsafe_paths() {
    let original = std::str::from_utf8(sample!("head")).unwrap();
    for (from, to) in [
        ("{\"format_version\":1", "{\"format_version\":2"),
        ("\"generation\":1", "\"generation\":1,\"generation\":2"),
        ("\"result\":\"applied\",", ""),
        ("\"result\":\"applied\"", "\"result\":\"pending\""),
        (
            "\"scope_version\":1",
            "\"scope_version\":1,\"scope_version\":1",
        ),
        (
            "\"version\":4",
            "\"version\":4,\"endpoint\":\"https://example.invalid\"",
        ),
        ("pages/", "../"),
    ] {
        let bad = original.replacen(from, to, 1);
        assert_ne!(bad, original);
        assert!(Head::decode(bad.as_bytes()).is_err(), "{from}");
    }
    let mut newer_writer = head();
    newer_writer.min_writer_version = 2;
    assert!(newer_writer.validate().is_ok());
    assert!(newer_writer.next().is_err());
    let song = std::str::from_utf8(sample!("song")).unwrap();
    for invalid in [
        "/Users/private/song.flac",
        "C:/music/song.flac",
        "../echo/db.sqlite",
        "file:///secret",
        "a/../../b",
    ] {
        assert!(DataPage::decode(song.replace("Artist/Track.flac", invalid).as_bytes()).is_err());
    }
    let extra = song.replace("\"album\":null", "\"album\":null,\"local_mapping\":{}");
    assert!(DataPage::decode(extra.as_bytes()).is_err());
    let artist = std::str::from_utf8(sample!("artist_cover")).unwrap();
    let extra = artist.replace(
        r#""action":"clear""#,
        r#""action":"clear","local_mapping":{}"#,
    );
    assert!(DataPage::decode(extra.as_bytes()).is_err());
    let mut duplicate = head();
    duplicate.receipts.push(duplicate.receipts[0]);
    assert!(duplicate.validate().is_err());
    let mut duplicate = DataPage::decode(sample!("song")).unwrap();
    duplicate.records.push(duplicate.records[0].clone());
    assert!(duplicate.validate().is_err());
}

#[test]
fn length_digest_range_and_completion_must_match() {
    let mut index = TypeIndex::decode(sample!("song-index")).unwrap();
    let mut reference = index.ranges[0].clone();
    assert!(reference.read(Kind::Playlist, sample!("song")).is_err());
    reference.first = Digest::of(b"wrong key");
    assert!(reference.read(Kind::Song, sample!("song")).is_err());
    index.ranges.push(index.ranges[0].clone());
    assert!(index.validate().is_err());
    let mut page = reference.page;
    page.byte_len += 1;
    assert!(page.read::<DataPage>(sample!("song")).is_err());
    page.byte_len -= 1;
    page.digest = Digest::of(b"wrong bytes");
    assert!(page.read::<DataPage>(sample!("song")).is_err());
    assert!("a".repeat(63).parse::<Digest>().is_err());
    assert!("A".repeat(64).parse::<Digest>().is_err());
    let mut complete = Claim::decode(sample!("completion")).unwrap();
    complete.resource_space_id = Uuid::new_v4();
    assert!(complete.validate().is_err());
    complete.state = ClaimState::Held { ttl_seconds: 0 };
    assert!(complete.validate().is_err());
}

#[test]
fn capacity_errors_are_explicit_before_any_truncation() {
    assert_eq!(
        Head::decode(&vec![b' '; MAX_HEAD_BYTES + 1]),
        Err(ProtocolError::Capacity)
    );
    assert_eq!(
        Claim::decode(&vec![b' '; MAX_CLAIM_BYTES + 1]),
        Err(ProtocolError::Capacity)
    );
    assert_eq!(
        DataPage::decode(&vec![b' '; MAX_PAGE_BYTES + 1]),
        Err(ProtocolError::Capacity)
    );
    assert_eq!(
        TypeIndex::decode(&vec![b' '; MAX_INDEX_BYTES + 1]),
        Err(ProtocolError::Capacity)
    );
    let mut song = DataPage::decode(sample!("song")).unwrap();
    if let Record::Song { title, .. } = &mut song.records[0] {
        *title = Some("x".repeat(MAX_RECORD_BYTES));
    }
    assert_eq!(song.encode(), Err(ProtocolError::Capacity));
    let mut index = TypeIndex::decode(sample!("song-index")).unwrap();
    index.ranges = (1..=MAX_PAGES_PER_SLOT + 1)
        .map(|i| {
            let digest = format!("{i:064x}").parse().unwrap();
            PageRange {
                first: digest,
                last: digest,
                page: PageRef::new(Uuid::from_u128(1), Uuid::from_u128(i as u128), b"data"),
            }
        })
        .collect();
    assert_eq!(index.encode(), Err(ProtocolError::Capacity));
    index.ranges.pop();
    index.encode().unwrap();
}

#[test]
fn fifty_thousand_songs_and_single_slot_skew_fit_the_v1_limits() {
    assert_eq!(TARGET_PAGE_BYTES, 32 * 1024);
    let seed = DataPage::decode(sample!("song")).unwrap().records.remove(0);
    for skew in [false, true] {
        let mut records = Vec::with_capacity(50_000);
        for i in 1..=50_000u128 {
            let id = Uuid::from_u128(i);
            let record = if skew {
                Record::Resource {
                    resource: Resource {
                        digest: format!("{i:064x}").parse().unwrap(),
                        byte_len: 32_000_000,
                        resource_space_id: Uuid::from_u128(1),
                        kind: ResourceKind::Audio,
                        mime: "audio/flac".to_string(),
                        songs: vec![id],
                    },
                }
            } else {
                let mut song = seed.clone();
                if let Record::Song { song_id, audio, .. } = &mut song {
                    *song_id = id;
                    *audio = Digest::of(id.as_bytes());
                }
                song
            };
            records.push(record);
        }
        records.sort_by_cached_key(Record::key);
        let kind = records[0].kind();
        for (kib, songs, resources) in [
            (32, (762, 3, 259_674), (589, 589, 200_897)),
            (64, (506, 2, 172_378), (295, 295, 100_643)),
            (128, (256, 1, 87_341), (147, 147, 50_176)),
            (256, (256, 1, 87_341), (74, 74, 25_356)),
        ] {
            let target = kib * 1024;
            let mut index = TypeIndex {
                format_version: 1,
                kind,
                ranges: Vec::new(),
            };
            let mut per_slot = [0usize; 256];
            let mut total = 0;
            for slice in records.chunk_by(|a, b| a.key().slot() == b.key().slot()) {
                for batch in slice.chunks(target / 384) {
                    let first = batch[0].key();
                    let last = batch.last().unwrap().key();
                    let page = DataPage {
                        format_version: 1,
                        kind,
                        slot: first.slot(),
                        records: batch.to_vec(),
                    };
                    let bytes = page.encode().unwrap();
                    assert!(bytes.len() <= target);
                    per_slot[usize::from(first.slot())] += 1;
                    total += batch.len();
                    index.ranges.push(PageRange {
                        first,
                        last,
                        page: PageRef::new(
                            Uuid::from_u128(1),
                            Uuid::from_u128(total as u128),
                            &bytes,
                        ),
                    });
                }
            }
            assert_eq!(total, 50_000);
            let bytes = index.encode().unwrap();
            assert_eq!(TypeIndex::decode(&bytes).unwrap(), index);
            assert_eq!(
                per_slot.iter().filter(|n| **n > 0).count(),
                if skew { 1 } else { 256 }
            );
            let largest = per_slot.into_iter().max().unwrap();
            assert_eq!(
                (index.ranges.len(), largest, bytes.len()),
                if skew { resources } else { songs },
                "{kib} KiB {kind:?}"
            );
            println!(
            "{kib} KiB {kind:?}: {} bytes in index, {} pages total, {largest} pages in largest slot",
            bytes.len(),
            index.ranges.len(),
        );
        }
    }
}
