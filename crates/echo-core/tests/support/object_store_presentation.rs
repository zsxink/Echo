//! Shared-catalog fixtures for song-identity presentation tests.
#![allow(dead_code)]
use super::{Fixture, G1, G2, OTHER, W};
use echo_core::application::detail::{GetSongDetail, GetSongLyrics, SongDetail, SongLyrics};
use echo_core::application::object_store::identity::{Choice, Evidence};
use echo_core::application::object_store::presentation::{
    AppliedPresentation, PresentationApplier,
};
use echo_core::application::object_store::{Catalog, Change, ObjectKey};
use echo_core::application::ports::{
    ControlPlanePort, CoverCache, DeviceIdProvider, SongRepository,
};
use echo_core::domain::entities::Song;
use echo_core::domain::ids::{Revision, SongId};
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::{
    HybridLogicalClock, LibraryRelativePath, PortableRecord, PortableRecordEnvelope, SongRecord,
};
use echo_core::domain::media::AudioFormat;
use echo_core::domain::object_store::identity::{Audio, IdentityMap};
use echo_core::domain::object_store::{
    Digest, Head, Kind, Mode, Outcome, Receipt, Record, Resource, ResourceKind,
};
use echo_core::infrastructure::metadata::LrcLyricsParser;
use echo_core::{LibraryRootId, RelativeMediaPath};
use std::sync::Arc;
use uuid::Uuid;

pub const H_BYTES: &[u8] = b"shared-audio-original";
pub const HP_BYTES: &[u8] = b"shared-audio-replacement";
pub const H2_BYTES: &[u8] = b"other-local-audio";
pub const L1_SONG: &[u8] = b"[00:01.00]G1 song lyric";
pub const L1_OVERLAY: &[u8] = b"[00:01.00]G1 overlay lyric\n[00:02.00]G1 second line";
pub const L2_SONG: &[u8] = b"[00:03.00]G2 song lyric";
pub const L2_OVERLAY: &[u8] = b"[00:04.00]G2 overlay lyric";

pub const RED_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xfd, 0xd4, 0x9a,
    0x73, 0x00, 0x00, 0x00, 0x10, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
    0x44, 0x0c, 0x10, 0x0a, 0x00, 0x1f, 0xee, 0x03, 0xfd, 0x8b, 0x5f, 0x14, 0xd4, 0x00, 0x00, 0x00,
    0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];
pub const BLUE_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xfd, 0xd4, 0x9a,
    0x73, 0x00, 0x00, 0x00, 0x0f, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0x60, 0xf8, 0x0f,
    0x46, 0x60, 0x0a, 0x00, 0x17, 0xf6, 0x03, 0xfd, 0x7e, 0xeb, 0x37, 0xf3, 0x00, 0x00, 0x00, 0x00,
    0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SharedWorld {
    pub h: Audio,
    pub hp: Audio,
    pub l1_song: Digest,
    pub l1_overlay: Digest,
    pub l2_song: Digest,
    pub l2_overlay: Digest,
    pub c1: Digest,
    pub c2: Digest,
}

pub fn audio_of(bytes: &[u8]) -> Audio {
    Audio {
        digest: Digest::of(bytes),
        byte_len: u64::try_from(bytes.len()).unwrap(),
    }
}

pub fn configure_control(f: &Fixture) {
    f.db.configure_library_control(Arc::new(f.control.clone()));
}

/// Build a fixture whose initial local library already contains the given
/// local songs, so identity evidence and durable song hashes agree.
pub fn local_fixture(songs: &[(Uuid, &str, &[u8])]) -> Fixture {
    let (f, state) = Fixture::unbound(&[], &Head::initial(Uuid::new_v4(), super::A), super::B);
    let mut batch = f.batch();
    for (id, path, bytes) in songs {
        let record = SongRecord {
            song_uuid: *id,
            revision: Revision::INITIAL,
            updated_by_device_id: f.db.current_device_id(),
            hlc: HybridLogicalClock::new(1, 0),
            media_path: LibraryRelativePath::new(path).unwrap(),
            content_hash: Digest::of(bytes).to_string(),
            added_at: 1,
            title: Some(format!("Local {id}")),
            artist: Some("Local Artist".into()),
            album: Some("Local Album".into()),
        };
        batch
            .records
            .push(PortableRecordEnvelope::new(PortableRecord::Song(record), None).unwrap());
    }
    f.journal().commit(None, &state, batch).unwrap();
    f
}

pub fn set_evidence(f: &mut Fixture, local: Uuid, bytes: &[u8]) {
    f.evidence.verified.insert(local, audio_of(bytes));
}

fn write_asset(f: &Fixture, bytes: &[u8]) -> Digest {
    let digest = Digest::of(bytes);
    let written = f
        .control
        .durability()
        .unwrap()
        .write_asset(f.root, bytes)
        .unwrap();
    assert_eq!(written, digest.to_string());
    digest
}

fn next_head(f: &Fixture) -> echo_core::domain::object_store::Head {
    let mut head = f.catalog.snapshot().head.next().unwrap();
    head.mode = Mode::Normal;
    head.initial_publish.complete = true;
    head.receipts = vec![Receipt {
        writer_id: super::A,
        batch_id: head.version - 1,
        intent_hash: Digest::of(&head.version.to_le_bytes()),
        result: Outcome::Applied,
        result_version: head.version,
    }];
    head
}

fn publish(f: &mut Fixture, changes: Vec<Change>) {
    let head = next_head(f);
    f.catalog
        .prepare(&f.store, head, changes)
        .unwrap()
        .publish(&mut f.catalog, &f.store)
        .unwrap();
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

fn g1_song(world: &SharedWorld, audio: Digest) -> Record {
    Record::Song {
        song_id: G1,
        audio,
        path: RelativeMediaPath::new("shared/same.flac").unwrap(),
        added_at: 1,
        title: Some("Song G1".into()),
        artist: Some("Artist G1".into()),
        album: Some("Album G1".into()),
        lyrics: Some(world.l1_song),
        cover: Some(world.c1),
    }
}

fn g2_song(world: &SharedWorld, audio: Digest) -> Record {
    Record::Song {
        song_id: G2,
        audio,
        path: RelativeMediaPath::new("shared/same.flac").unwrap(),
        added_at: 1,
        title: Some("Song G2".into()),
        artist: Some("Artist G2".into()),
        album: Some("Album G2".into()),
        lyrics: Some(world.l2_song),
        cover: Some(world.c2),
    }
}

fn g1_overlay(world: &SharedWorld) -> Record {
    Record::Overlay {
        song_id: G1,
        title: Some("Overlay G1".into()),
        artist: None,
        album: Some("Overlay Album G1".into()),
        lyrics: Some(world.l1_overlay),
        cover: None,
    }
}

fn g2_overlay(world: &SharedWorld) -> Record {
    Record::Overlay {
        song_id: G2,
        title: Some("Overlay G2".into()),
        artist: Some("Overlay Artist G2".into()),
        album: None,
        lyrics: Some(world.l2_overlay),
        cover: Some(world.c2),
    }
}

pub fn publish_shared(f: &mut Fixture) -> SharedWorld {
    let world = SharedWorld {
        h: audio_of(H_BYTES),
        hp: audio_of(HP_BYTES),
        l1_song: write_asset(f, L1_SONG),
        l1_overlay: write_asset(f, L1_OVERLAY),
        l2_song: write_asset(f, L2_SONG),
        l2_overlay: write_asset(f, L2_OVERLAY),
        c1: write_asset(f, RED_PNG),
        c2: write_asset(f, BLUE_PNG),
    };
    let space = f.catalog.snapshot().head.resource_space_id;
    let changes = vec![
        audio_resource(space, world.h, vec![G1, G2]).into(),
        lyrics_resource(space, world.l1_song, L1_SONG).into(),
        lyrics_resource(space, world.l1_overlay, L1_OVERLAY).into(),
        lyrics_resource(space, world.l2_song, L2_SONG).into(),
        lyrics_resource(space, world.l2_overlay, L2_OVERLAY).into(),
        image_resource(space, world.c1, RED_PNG).into(),
        image_resource(space, world.c2, BLUE_PNG).into(),
        g1_song(&world, world.h.digest).into(),
        g2_song(&world, world.h.digest).into(),
        g1_overlay(&world).into(),
        g2_overlay(&world).into(),
    ];
    publish(f, changes);
    world
}

pub fn confirm_selected(f: &Fixture, pairs: &[(Uuid, Uuid)]) {
    let choices: Vec<Choice> = pairs
        .iter()
        .map(|(local, shared)| Choice::Select {
            local: *local,
            shared: *shared,
        })
        .collect();
    let preview = f.preview();
    f.journal()
        .confirm_identities(&f.store, &preview, &f.evidence, &choices, f.batch())
        .unwrap();
}

pub fn insert_local_song(f: &Fixture, id: Uuid, path: &str, bytes: &[u8], title: &str) -> SongId {
    let song_id = SongId::from_uuid(id);
    let mut song = Song::new(
        song_id,
        f.root,
        RelativeMediaPath::new(path).unwrap(),
        Revision::INITIAL,
    );
    song.apply_scan_facts(
        Digest::of(bytes).to_string(),
        u64::try_from(bytes.len()).unwrap(),
        1,
        AudioFormat::Flac,
    );
    song.apply_metadata(
        Some(title.into()),
        Some("Local Artist".into()),
        Some("Local Album".into()),
        None,
    );
    SongRepository::upsert(&f.db, &song).unwrap();
    SongRepository::set_availability(
        &f.db,
        song_id,
        echo_core::domain::entities::SongAvailability::Available,
    )
    .unwrap();
    song_id
}

pub fn commit_local_song_record(f: &Fixture, id: Uuid, path: &str, bytes: &[u8], title: &str) {
    let record = SongRecord {
        song_uuid: id,
        revision: Revision::INITIAL,
        updated_by_device_id: f.db.current_device_id(),
        hlc: HybridLogicalClock::new(1, 0),
        media_path: LibraryRelativePath::new(path).unwrap(),
        content_hash: Digest::of(bytes).to_string(),
        added_at: 1,
        title: Some(title.into()),
        artist: Some("Local Artist".into()),
        album: Some("Local Album".into()),
    };
    let batch = LibraryBatch::new(
        Uuid::new_v4(),
        f.scope.local,
        ChangeOrigin::LocalEdit,
        vec![PortableRecordEnvelope::new(PortableRecord::Song(record), None).unwrap()],
    );
    f.control
        .durability()
        .unwrap()
        .commit(f.root, &batch)
        .unwrap();
}

pub fn root_path(f: &Fixture, relative: &str) -> std::path::PathBuf {
    f.dir.path().join("local").join(relative)
}

pub fn write_root_file(f: &Fixture, relative: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = root_path(f, relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, bytes).unwrap();
    path
}

pub fn apply_presentation(
    f: &Fixture,
    catalog: &Catalog,
    map: &IdentityMap,
    cache: &dyn CoverCache,
    local: SongId,
) -> Result<AppliedPresentation, echo_core::error::Error> {
    let parser = LrcLyricsParser;
    PresentationApplier {
        control: &f.control,
        songs: &f.db,
        unit: &f.db,
        parser: &parser,
        cover_cache: cache,
        device: &f.db,
        root: f.root,
    }
    .apply(catalog, map, local)
}

pub fn detail(f: &Fixture, local: SongId) -> SongDetail {
    GetSongDetail::new(&f.db, &f.db, &f.db)
        .execute(local)
        .unwrap()
}

pub fn lyrics(f: &Fixture, local: SongId) -> SongLyrics {
    GetSongLyrics::new(&f.db).execute(local).unwrap()
}

pub fn replace_g1_audio(f: &mut Fixture, world: &SharedWorld) -> Audio {
    let hp = audio_of(HP_BYTES);
    let space = f.catalog.snapshot().head.resource_space_id;
    publish(
        f,
        vec![
            audio_resource(space, hp, vec![G1]).into(),
            audio_resource(space, world.h, vec![G2]).into(),
            g1_song(world, hp.digest).into(),
        ],
    );
    hp
}

pub fn delete_g1(f: &mut Fixture, world: &SharedWorld, g1_audio: Audio) {
    let head = next_head(f);
    let mut changes = vec![
        Change::Remove(ObjectKey::uuid(Kind::Song, G1)),
        Change::Remove(ObjectKey::uuid(Kind::Overlay, G1)),
        Change::Remove(ObjectKey::resource(world.l1_song)),
        Change::Remove(ObjectKey::resource(world.l1_overlay)),
        Change::Remove(ObjectKey::resource(world.c1)),
        Change::Remove(ObjectKey::resource(g1_audio.digest)),
        Change::from(Record::Tombstone {
            target: Kind::Song,
            object_id: G1,
            writer_id: super::A,
            deleted_version: head.version,
        }),
    ];
    if g1_audio.digest == world.h.digest {
        changes.retain(|change| {
            !matches!(change, Change::Remove(key) if key.kind == Kind::Resource && key.digest == g1_audio.digest)
        });
    }
    changes.push(audio_resource(head.resource_space_id, world.h, vec![G2]).into());
    f.catalog
        .prepare(&f.store, head, changes)
        .unwrap()
        .publish(&mut f.catalog, &f.store)
        .unwrap();
}

pub fn delete_g2(f: &mut Fixture, world: &SharedWorld) {
    let head = next_head(f);
    let changes = vec![
        Change::Remove(ObjectKey::uuid(Kind::Song, G2)),
        Change::Remove(ObjectKey::uuid(Kind::Overlay, G2)),
        Change::Remove(ObjectKey::resource(world.l2_song)),
        Change::Remove(ObjectKey::resource(world.l2_overlay)),
        Change::Remove(ObjectKey::resource(world.c2)),
        Change::Remove(ObjectKey::resource(world.h.digest)),
        Change::from(Record::Tombstone {
            target: Kind::Song,
            object_id: G2,
            writer_id: super::A,
            deleted_version: head.version,
        }),
    ];
    f.catalog
        .prepare(&f.store, head, changes)
        .unwrap()
        .publish(&mut f.catalog, &f.store)
        .unwrap();
}

pub fn evidence_for(f: &mut Fixture, local: Uuid, bytes: &[u8]) {
    let mut evidence = Evidence::default();
    evidence.verified.insert(local, audio_of(bytes));
    f.evidence = evidence;
}

pub fn set_verified(f: &mut Fixture, pairs: &[(Uuid, &[u8])]) {
    let mut evidence = Evidence::default();
    for (local, bytes) in pairs {
        evidence.verified.insert(*local, audio_of(bytes));
    }
    f.evidence = evidence;
}

pub const fn local_id() -> Uuid {
    W
}

pub const fn other_id() -> Uuid {
    OTHER
}

pub const fn library_root(f: &Fixture) -> LibraryRootId {
    f.root
}
