//! Fixed identity set and independent oracle for T20. A deliberately hot
//! primary slot exercises overflow at every candidate target.
use echo_core::{
    application::object_store::{Catalog, ObjectKey},
    application::ports::object_store::{Condition, ContentStore, VersionStore},
    domain::object_store::{
        writer::Intent, Counter, Digest, Head, Mode, Outcome, Receipt, Record, Resource,
        ResourceKind,
    },
    RelativeMediaPath,
};
use std::collections::BTreeMap;
use uuid::Uuid;

const WRITER: Uuid = Uuid::from_u128(2);
const SONGS: usize = 300;
const LISTS: usize = 2000;
const AUDIO: &[u8] = b"T20 shared media sample";

pub struct Workload {
    ids: Vec<Uuid>,
    pub expected: BTreeMap<ObjectKey, Record>,
}

fn playlist(id: Uuid, revision: u64) -> Record {
    Record::Playlist {
        playlist_id: id,
        name: format!("T20-{:010}-{revision:010}", id.as_u128()),
        created_at: Some(1),
        cover: None,
    }
}

fn statistics(song_id: Uuid, count: u64) -> Record {
    Record::Statistics {
        song_id,
        counters: vec![Counter {
            writer_id: WRITER,
            count,
        }],
    }
}

fn put(records: &mut BTreeMap<ObjectKey, Record>, value: Record) {
    assert!(records.insert(ObjectKey::of(&value), value).is_none());
}

impl Workload {
    pub fn seed(store: &(impl VersionStore + ContentStore), target: usize) -> (Self, Catalog) {
        let mut head = Head::initial(Uuid::from_u128(1), WRITER);
        head.resource_space_id = Uuid::from_u128(3);
        store.publish(Condition::Create, &head).unwrap();
        let mut catalog = Catalog::load(store).unwrap();
        let ids: Vec<_> = (100..)
            .map(Uuid::from_u128)
            .filter(|id| Digest::of(id.as_bytes()).slot() == 0)
            .take(LISTS + SONGS)
            .collect();
        let audio = Digest::of(AUDIO);
        let resource = Resource {
            digest: audio,
            byte_len: AUDIO.len() as u64,
            resource_space_id: head.resource_space_id,
            kind: ResourceKind::Audio,
            mime: "audio/flac".into(),
            songs: ids[..SONGS].to_vec(),
        };
        store.create(&resource, &mut &AUDIO[..]).unwrap();
        let mut expected = BTreeMap::new();
        put(&mut expected, Record::Resource { resource });
        for &song_id in &ids[..SONGS] {
            put(
                &mut expected,
                Record::Song {
                    song_id,
                    audio,
                    added_at: 1,
                    path: RelativeMediaPath::new(&format!("{song_id}.flac")).unwrap(),
                    title: None,
                    artist: None,
                    album: None,
                    cover: None,
                    lyrics: None,
                },
            );
            put(
                &mut expected,
                Record::Favorite {
                    song_id,
                    liked: false,
                },
            );
            put(&mut expected, statistics(song_id, 10_000));
        }
        for &id in &ids[SONGS..] {
            put(&mut expected, playlist(id, 0));
        }
        let mut next = head.next().unwrap();
        next.mode = Mode::Normal;
        next.initial_publish.complete = true;
        next.receipts.push(Receipt {
            writer_id: WRITER,
            batch_id: 1,
            result_version: next.version,
            result: Outcome::Applied,
            intent_hash: Digest::of(
                &serde_json::to_vec(&expected.values().collect::<Vec<_>>()).unwrap(),
            ),
        });
        catalog
            .prepare_with_target(
                store,
                next,
                expected.values().cloned().map(Into::into),
                target,
            )
            .unwrap()
            .publish(&mut catalog, store)
            .unwrap();
        (Self { ids, expected }, catalog)
    }

    pub fn edit(&mut self, number: u64) -> Intent {
        let step = usize::try_from((number - 1) / 3).unwrap();
        let song_id = self.ids[step % SONGS];
        let cycle = u64::try_from(step / SONGS).unwrap();
        let local = match number % 3 {
            1 => Record::Favorite {
                song_id,
                liked: cycle.is_multiple_of(2),
            },
            2 => playlist(self.ids[SONGS + step % LISTS], number),
            _ => statistics(song_id, 10_001 + cycle),
        };
        let base = self.expected.insert(ObjectKey::of(&local), local.clone());
        assert!(base.as_ref().is_some_and(|old| old != &local));
        Intent {
            operation_id: Uuid::from_u128(1_000_000 + u128::from(number)),
            base,
            local,
        }
    }

    pub fn check(&self, store: &(impl VersionStore + ContentStore), catalog: &Catalog) -> String {
        let recovered = Catalog::load(store).unwrap();
        assert_eq!(recovered.snapshot(), catalog.snapshot());
        assert!(recovered.records().eq(self.expected.values()));
        let bytes = serde_json::to_vec(&recovered.records().collect::<Vec<_>>()).unwrap();
        Digest::of(&bytes).to_string()
    }
}

pub fn next(head: &Head, number: u64, intent: &Intent) -> Head {
    let mut next = head.next().unwrap();
    let batch_id = number + 1;
    let payload = serde_json::to_vec(&("echo.intent.v1", WRITER, batch_id, [intent])).unwrap();
    next.receipts = vec![Receipt {
        writer_id: WRITER,
        batch_id,
        intent_hash: Digest::of(&payload),
        result_version: next.version,
        result: Outcome::Applied,
    }];
    next
}
