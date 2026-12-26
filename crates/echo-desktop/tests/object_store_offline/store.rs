//! Local stand-in for a shared object store plus the two-identity catalog.
#![allow(dead_code)]
use echo_core::application::object_store::{Catalog, Change, ObjectKey};
use echo_core::application::ports::object_store::{
    Condition, Snapshot, StoreError, StoreResult, VersionStore,
};
use echo_core::application::ports::ControlPlanePort;
use echo_core::domain::object_store::identity::Audio;
use echo_core::domain::object_store::{
    Digest, Document, Head, Kind, Mode, Outcome, PageRef, Receipt, Record, Resource, ResourceKind,
    MAX_INDEX_BYTES,
};
use echo_core::{LibraryRootId, RelativeMediaPath};
use std::collections::HashMap;
use std::sync::Mutex;
use uuid::Uuid;

pub const A: Uuid = Uuid::from_u128(1);
pub const B: Uuid = Uuid::from_u128(2);
pub const G1: Uuid = Uuid::from_u128(4);
pub const G2: Uuid = Uuid::from_u128(5);

pub const L1_BYTES: &[u8] = b"[00:01.00]G1 shared lyric";
pub const L2_BYTES: &[u8] = b"[00:02.00]G2 shared lyric";

const RED_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xfd, 0xd4, 0x9a,
    0x73, 0x00, 0x00, 0x00, 0x10, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
    0x44, 0x0c, 0x10, 0x0a, 0x00, 0x1f, 0xee, 0x03, 0xfd, 0x8b, 0x5f, 0x14, 0xd4, 0x00, 0x00, 0x00,
    0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];
const BLUE_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xfd, 0xd4, 0x9a,
    0x73, 0x00, 0x00, 0x00, 0x0f, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0x60, 0xf8, 0x0f,
    0x46, 0x60, 0x0a, 0x00, 0x17, 0xf6, 0x03, 0xfd, 0x7e, 0xeb, 0x37, 0xf3, 0x00, 0x00, 0x00, 0x00,
    0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

#[derive(Default)]
pub struct TestStore(Mutex<StoreState>);

#[derive(Default)]
struct StoreState {
    head: Option<Snapshot>,
    objects: HashMap<String, Vec<u8>>,
}

impl VersionStore for TestStore {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        let state = self.0.lock().unwrap();
        let snapshot = state.head.as_ref().ok_or(StoreError::Missing)?;
        let changed = (known != Some(&snapshot.token)).then(|| snapshot.clone());
        drop(state);
        Ok(changed)
    }

    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String> {
        let mut state = self.0.lock().unwrap();
        match (condition, &state.head) {
            (Condition::Create, None) => (),
            (Condition::Match(token), Some(snapshot)) if token == snapshot.token => {
                snapshot.head.validate_successor(candidate)?;
            }
            _ => return Err(StoreError::Changed),
        }
        let token = Digest::of(&candidate.encode()?).to_string();
        state.head = Some(Snapshot {
            head: candidate.clone(),
            token: token.clone(),
        });
        drop(state);
        Ok(token)
    }

    fn page(&self, reference: &PageRef) -> StoreResult<Vec<u8>> {
        let state = self.0.lock().unwrap();
        state
            .objects
            .get(&reference.key)
            .cloned()
            .ok_or(StoreError::Missing)
    }

    fn create_page(&self, reference: &PageRef, bytes: &[u8]) -> StoreResult<()> {
        reference.validate(MAX_INDEX_BYTES)?;
        if reference.byte_len != bytes.len() || reference.digest != Digest::of(bytes) {
            return Err(StoreError::Invalid);
        }
        let mut state = self.0.lock().unwrap();
        if state.objects.contains_key(&reference.key) {
            return Err(StoreError::Changed);
        }
        state.objects.insert(reference.key.clone(), bytes.to_vec());
        drop(state);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SharedWorld {
    pub h: Audio,
    pub hp: Audio,
    pub l1: Digest,
    pub l2: Digest,
    pub c1: Digest,
    pub c2: Digest,
}

pub fn init_store() -> (TestStore, Catalog) {
    let store = TestStore::default();
    let head = Head::initial(Uuid::new_v4(), A);
    store.publish(Condition::Create, &head).unwrap();
    let catalog = Catalog::load(&store).unwrap();
    (store, catalog)
}

pub fn audio_of(bytes: &[u8]) -> Audio {
    Audio {
        digest: Digest::of(bytes),
        byte_len: u64::try_from(bytes.len()).unwrap(),
    }
}

fn next_head(catalog: &Catalog) -> Head {
    let mut head = catalog.snapshot().head.next().unwrap();
    head.mode = Mode::Normal;
    head.initial_publish.complete = true;
    head.receipts = vec![Receipt {
        writer_id: A,
        batch_id: head.version - 1,
        intent_hash: Digest::of(&head.version.to_le_bytes()),
        result: Outcome::Applied,
        result_version: head.version,
    }];
    head
}

fn publish(store: &TestStore, catalog: &mut Catalog, changes: Vec<Change>) {
    let head = next_head(catalog);
    catalog
        .prepare(store, head, changes)
        .unwrap()
        .publish(catalog, store)
        .unwrap();
}

fn write_asset(control: &dyn ControlPlanePort, root: LibraryRootId, bytes: &[u8]) -> Digest {
    let digest = Digest::of(bytes);
    assert_eq!(
        control
            .durability()
            .unwrap()
            .write_asset(root, bytes)
            .unwrap(),
        digest.to_string()
    );
    digest
}

fn lyrics_resource(space: Uuid, digest: Digest, bytes: &[u8]) -> Record {
    Record::Resource {
        resource: Resource {
            digest,
            byte_len: u64::try_from(bytes.len()).unwrap(),
            resource_space_id: space,
            kind: ResourceKind::Lyrics,
            mime: "text/plain".into(),
            songs: vec![],
        },
    }
}

fn image_resource(space: Uuid, digest: Digest, bytes: &[u8]) -> Record {
    Record::Resource {
        resource: Resource {
            digest,
            byte_len: u64::try_from(bytes.len()).unwrap(),
            resource_space_id: space,
            kind: ResourceKind::Image,
            mime: "image/png".into(),
            songs: vec![],
        },
    }
}

fn audio_resource(space: Uuid, audio: Audio, songs: Vec<Uuid>) -> Record {
    Record::Resource {
        resource: Resource {
            digest: audio.digest,
            byte_len: audio.byte_len,
            resource_space_id: space,
            kind: ResourceKind::Audio,
            mime: "audio/flac".into(),
            songs,
        },
    }
}

fn g1_song(world: SharedWorld, audio: Digest) -> Record {
    Record::Song {
        song_id: G1,
        audio,
        path: RelativeMediaPath::new("shared/same.flac").unwrap(),
        added_at: 1,
        title: Some("Song G1".into()),
        artist: Some("Artist G1".into()),
        album: Some("Album G1".into()),
        lyrics: Some(world.l1),
        cover: Some(world.c1),
    }
}

fn g2_song(world: SharedWorld, audio: Digest) -> Record {
    Record::Song {
        song_id: G2,
        audio,
        path: RelativeMediaPath::new("shared/same.flac").unwrap(),
        added_at: 1,
        title: Some("Song G2".into()),
        artist: Some("Artist G2".into()),
        album: Some("Album G2".into()),
        lyrics: Some(world.l2),
        cover: Some(world.c2),
    }
}

fn g1_overlay(world: SharedWorld) -> Record {
    Record::Overlay {
        song_id: G1,
        title: Some("Overlay G1".into()),
        artist: None,
        album: Some("Overlay Album G1".into()),
        lyrics: Some(world.l1),
        cover: None,
    }
}

fn g2_overlay(world: SharedWorld) -> Record {
    Record::Overlay {
        song_id: G2,
        title: Some("Overlay G2".into()),
        artist: Some("Overlay Artist G2".into()),
        album: None,
        lyrics: Some(world.l2),
        cover: Some(world.c2),
    }
}

pub fn publish_shared(
    control: &dyn ControlPlanePort,
    root: LibraryRootId,
    store: &TestStore,
    catalog: &mut Catalog,
    imported_audio: Audio,
) -> SharedWorld {
    let world = SharedWorld {
        h: imported_audio,
        hp: audio_of(b"replacement shared audio bytes"),
        l1: write_asset(control, root, L1_BYTES),
        l2: write_asset(control, root, L2_BYTES),
        c1: write_asset(control, root, RED_PNG),
        c2: write_asset(control, root, BLUE_PNG),
    };
    let space = catalog.snapshot().head.resource_space_id;
    publish(
        store,
        catalog,
        vec![
            audio_resource(space, world.h, vec![G1, G2]).into(),
            lyrics_resource(space, world.l1, L1_BYTES).into(),
            lyrics_resource(space, world.l2, L2_BYTES).into(),
            image_resource(space, world.c1, RED_PNG).into(),
            image_resource(space, world.c2, BLUE_PNG).into(),
            g1_song(world, world.h.digest).into(),
            g2_song(world, world.h.digest).into(),
            g1_overlay(world).into(),
            g2_overlay(world).into(),
        ],
    );
    world
}

pub fn replace_g1_audio(store: &TestStore, catalog: &mut Catalog, world: SharedWorld) -> Audio {
    let hp = world.hp;
    let space = catalog.snapshot().head.resource_space_id;
    publish(
        store,
        catalog,
        vec![
            audio_resource(space, hp, vec![G1]).into(),
            audio_resource(space, world.h, vec![G2]).into(),
            g1_song(world, hp.digest).into(),
        ],
    );
    hp
}

pub fn delete_g1(store: &TestStore, catalog: &mut Catalog, world: SharedWorld, g1_audio: Audio) {
    let head = next_head(catalog);
    let mut changes = vec![
        Change::Remove(ObjectKey::uuid(Kind::Song, G1)),
        Change::Remove(ObjectKey::uuid(Kind::Overlay, G1)),
        Change::Remove(ObjectKey::resource(world.l1)),
        Change::Remove(ObjectKey::resource(world.c1)),
        Change::Remove(ObjectKey::resource(g1_audio.digest)),
        Change::from(Record::Tombstone {
            target: Kind::Song,
            object_id: G1,
            writer_id: A,
            deleted_version: head.version,
        }),
    ];
    if g1_audio.digest == world.h.digest {
        changes.retain(|change| {
            !matches!(change, Change::Remove(key) if key.kind == Kind::Resource && key.digest == g1_audio.digest)
        });
    }
    changes.push(audio_resource(head.resource_space_id, world.h, vec![G2]).into());
    catalog
        .prepare(store, head, changes)
        .unwrap()
        .publish(catalog, store)
        .unwrap();
}
