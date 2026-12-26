//! Catalog visibility, reference integrity and bounded rewrite regression tests.
#[path = "support/object_store.rs"]
mod memory;

use echo_core::application::object_store::{Catalog, Change, ObjectKey};
use echo_core::application::ports::object_store::{Condition, StoreError, VersionStore};
use echo_core::domain::object_store::{
    DataPage, Digest, Document, Head, Kind, Mode, Outcome, ProtocolError, Receipt, Record,
    Resource, ResourceKind, TypeIndex,
};
use echo_core::RelativeMediaPath;
use memory::MemoryStore;
use uuid::Uuid;

fn fresh() -> (MemoryStore, Catalog) {
    let store = MemoryStore::default();
    let root = Head::initial(Uuid::from_u128(1), Uuid::from_u128(2));
    store.publish(Condition::Create, &root).unwrap();
    let catalog = Catalog::load(&store).unwrap();
    (store, catalog)
}

fn next(catalog: &Catalog) -> Head {
    let mut head = catalog.snapshot().head.next().unwrap();
    head.mode = Mode::Normal;
    head.initial_publish.complete = true;
    let writer_id = head.initial_publish.writer_id;
    let batch_id = head.receipts.first().map_or(1, |r| r.batch_id + 1);
    head.receipts = vec![Receipt {
        writer_id,
        batch_id,
        result_version: head.version,
        intent_hash: Digest::of(&batch_id.to_le_bytes()),
        result: Outcome::Applied,
    }];
    head
}

fn playlist(id: Uuid, name: &str) -> Record {
    Record::Playlist {
        playlist_id: id,
        name: name.to_owned(),
        created_at: None,
        cover: None,
    }
}

fn same_slot(n: usize) -> Vec<Uuid> {
    (1..)
        .map(Uuid::from_u128)
        .filter(|id| Digest::of(id.as_bytes()).slot() == 0)
        .take(n)
        .collect()
}

#[test]
fn half_written_tree_is_invisible_and_only_one_root_can_win() {
    let (store, mut local) = fresh();
    let mut remote = Catalog::load(&store).unwrap();
    let a = playlist(Uuid::from_u128(9), "A");
    let b = playlist(Uuid::from_u128(10), "B");
    let plan = local
        .prepare(&store, next(&local), [a.clone().into()])
        .unwrap();
    assert_eq!(store.0.lock().unwrap().page_writes, 2);
    assert_eq!(Catalog::load(&store).unwrap().records().count(), 0);
    let race = remote
        .prepare(&store, next(&remote), [b.clone().into()])
        .unwrap();
    plan.publish(&mut local, &store).unwrap();
    assert_eq!(race.publish(&mut remote, &store), Err(StoreError::Changed));
    assert_eq!(remote.records().count(), 0);
    assert_eq!(remote.refresh(&store).unwrap(), [ObjectKey::of(&a)]);
    assert_eq!(remote.get(ObjectKey::of(&a)), Some(&a));
    assert_eq!(remote.get(ObjectKey::of(&b)), None);
}

#[test]
fn zero_difference_uses_one_request_and_equivalent_edits_write_no_pages() {
    let (store, mut local) = fresh();
    let ids = same_slot(3);
    let data = ids
        .iter()
        .enumerate()
        .map(|(i, id)| playlist(*id, &format!("list {i}")))
        .collect::<Vec<_>>();
    let edits = || data.iter().cloned().map(Change::from);
    local
        .prepare(&store, next(&local), edits())
        .unwrap()
        .publish(&mut local, &store)
        .unwrap();
    assert_eq!(store.0.lock().unwrap().page_writes, 2);
    let reads = store.0.lock().unwrap().head_reads;
    assert!(local.refresh(&store).unwrap().is_empty());
    let unchanged = local.prepare(&store, next(&local), edits()).unwrap();
    assert_eq!(unchanged.candidate().indexes, local.snapshot().head.indexes);
    assert!(unchanged.retired().is_empty());
    let state = store.0.lock().unwrap();
    assert_eq!(state.head_reads, reads + 1);
    assert_eq!(
        (state.page_reads, state.page_writes, state.publications),
        (0, 2, 2)
    );
}

#[test]
fn splitting_only_rewrites_the_original_range_and_its_index() {
    let (store, mut local) = fresh();
    let mut ids = same_slot(1600);
    ids.sort_by_cached_key(|id| Digest::of(id.as_bytes()));
    let edits = |id: &Uuid| Change::from(playlist(*id, &id.to_string()));
    local
        .prepare(&store, next(&local), ids.iter().step_by(2).map(edits))
        .unwrap()
        .publish(&mut local, &store)
        .unwrap();
    let mut reader = Catalog::load(&store).unwrap();
    let ranges = local.index(Kind::Playlist).unwrap().ranges.clone();
    assert!(ranges.len() >= 2);
    let first_end = ranges[0].last;
    let additions = ids
        .iter()
        .skip(1)
        .step_by(2)
        .take_while(|id| Digest::of(id.as_bytes()) < first_end)
        .map(edits)
        .collect::<Vec<_>>();
    let expected = additions.len();
    let plan = local.prepare(&store, next(&local), additions).unwrap();
    assert_eq!(plan.retired().len(), 2);
    let retired = plan.retired().to_vec();
    assert_eq!(retired[0], ranges[0].page);
    plan.publish(&mut local, &store).unwrap();
    let new = &local.index(Kind::Playlist).unwrap().ranges;
    assert!(new.len() > ranges.len());
    assert!(new.ends_with(&ranges[1..]));
    let reads = {
        let mut state = store.0.lock().unwrap();
        for page in retired {
            state.objects.remove(&page.key);
        }
        state.page_reads
    };
    assert_eq!(reader.refresh(&store).unwrap().len(), expected);
    assert_eq!(
        store.0.lock().unwrap().page_reads - reads,
        new.len() - ranges.len() + 2
    );
    assert!(reader.records().eq(local.records()));
}

#[test]
fn validates_cross_page_references_in_the_final_view_in_both_directions() {
    let (store, mut local) = fresh();
    let song_id = Uuid::from_u128(40);
    let audio = Digest::of(b"bytes");
    let song = Record::Song {
        song_id,
        audio,
        path: RelativeMediaPath::new("one.flac").unwrap(),
        added_at: 1,
        title: None,
        artist: None,
        album: None,
        lyrics: None,
        cover: None,
    };
    let resource = Record::Resource {
        resource: Resource {
            digest: audio,
            byte_len: 5,
            resource_space_id: local.snapshot().head.resource_space_id,
            kind: ResourceKind::Audio,
            mime: "audio/flac".into(),
            songs: vec![song_id],
        },
    };
    let like = Record::Favorite {
        song_id,
        liked: true,
    };
    for bad in [song.clone(), resource.clone(), like.clone()] {
        assert!(matches!(
            local.prepare(&store, next(&local), [bad.into()]),
            Err(StoreError::Protocol(ProtocolError::Reference))
        ));
    }
    assert_eq!(store.0.lock().unwrap().page_writes, 0);
    local
        .prepare(
            &store,
            next(&local),
            [like.into(), song.into(), resource.into()],
        )
        .unwrap()
        .publish(&mut local, &store)
        .unwrap();
    let remove = Change::Remove(ObjectKey::resource(audio));
    assert!(matches!(
        local.prepare(&store, next(&local), [remove]),
        Err(StoreError::Protocol(ProtocolError::Reference))
    ));
    let member = Record::Member {
        member_id: Uuid::new_v4(),
        playlist_id: Uuid::new_v4(),
        song_id,
        append_key: 1,
        writer_id: Uuid::new_v4(),
        added_at: None,
    };
    assert!(local
        .prepare(&store, next(&local), [member.into()])
        .is_err());
    let mut state = store.0.lock().unwrap();
    let broken = state.head.as_mut().unwrap();
    broken.head.indexes.retain(|i| i.kind != Kind::Song);
    drop(state);
    assert!(matches!(
        Catalog::load(&store),
        Err(StoreError::Protocol(ProtocolError::Reference))
    ));
}

#[test]
fn damaged_or_missing_page_does_not_advance_reader() {
    let (store, mut local) = fresh();
    let mut reader = Catalog::load(&store).unwrap();
    let before = reader.snapshot().clone();
    let record = playlist(Uuid::new_v4(), "test");
    local
        .prepare(&store, next(&local), [record.into()])
        .unwrap()
        .publish(&mut local, &store)
        .unwrap();
    let range = &local.index(Kind::Playlist).unwrap().ranges[0];
    let key = range.page.key.clone();
    let original = store.0.lock().unwrap().objects.remove(&key).unwrap();
    assert_eq!(
        reader.refresh(&store),
        Err(StoreError::Protocol(ProtocolError::Reference))
    );
    let mut corrupt = original.clone();
    corrupt[1] = 0;
    store.0.lock().unwrap().objects.insert(key.clone(), corrupt);
    assert_eq!(
        reader.refresh(&store),
        Err(StoreError::Protocol(ProtocolError::Reference))
    );
    assert_eq!(reader.snapshot(), &before);
    store.0.lock().unwrap().objects.insert(key, original);
    assert_eq!(reader.refresh(&store).unwrap().len(), 1);
}

#[test]
fn fixed_v1_catalog_reads_and_verifies_every_link() {
    let root = Head::decode(include_bytes!("fixtures/object_store/head.json")).unwrap();
    let store = MemoryStore::default();
    store.publish(Condition::Create, &root).unwrap();
    macro_rules! add {
        ($name:literal) => {{
            let bytes = include_bytes!(concat!("fixtures/object_store/", $name, "-index.json"));
            let index = TypeIndex::decode(bytes).unwrap();
            let key = root
                .indexes
                .iter()
                .find(|r| r.kind == index.kind)
                .unwrap()
                .page
                .key
                .clone();
            let data = include_bytes!(concat!("fixtures/object_store/", $name, ".json"));
            DataPage::decode(data).unwrap();
            let mut state = store.0.lock().unwrap();
            state.objects.insert(key, bytes.to_vec());
            state
                .objects
                .insert(index.ranges[0].page.key.clone(), data.to_vec());
        }};
    }
    add!("song");
    add!("artist_cover");
    add!("tombstone");
    add!("resource");
    let mut local = Catalog::load(&store).unwrap();
    assert_eq!(local.records().count(), 4);
    let mut reader = Catalog::load(&store).unwrap();
    let key = ObjectKey::uuid(Kind::Song, Uuid::from_u128(4));
    let mut song = local.get(key).unwrap().clone();
    if let Record::Song { path, .. } = &mut song {
        *path = RelativeMediaPath::new("artist/Track.flac").unwrap();
    }
    let mut changed = local.snapshot().head.next().unwrap();
    let receipt = &mut changed.receipts[0];
    receipt.batch_id += 1;
    receipt.result_version = changed.version;
    local
        .prepare(&store, changed, [song.into()])
        .unwrap()
        .publish(&mut local, &store)
        .unwrap();
    assert_eq!(reader.refresh(&store).unwrap(), [key]);
    assert!(
        matches!(reader.get(key),Some(Record::Song{path,..}) if path.normalized()=="artist/Track.flac")
    );
}
