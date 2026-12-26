//! Task 4.3: initial exclusive publication, empty restore, existing-library
//! merge preview, full verification and targeted repair inspection.
#![allow(clippy::too_many_lines, clippy::missing_panics_doc)]

#[path = "support/object_store_join.rs"]
mod join_support;
#[path = "support/object_store.rs"]
mod memory;

use echo_core::application::object_store::identity::Evidence;
use echo_core::application::object_store::join::{
    FullCheckReport, Initial, Join, JoinConflict, JoinError, JoinOptions, JoinPending,
    LocalOriginalState, Provenance, RemoteOriginalState, RepairAction, StaleReason,
};
use echo_core::application::object_store::publication::{Goal, Progress, Publisher};
use echo_core::application::object_store::Catalog;
use echo_core::application::ports::object_store::Snapshot;
use echo_core::application::ports::{ControlPlanePort, LibraryDurabilityPort};
use echo_core::domain::ids::Revision;
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::*;
use echo_core::domain::object_store::identity::Audio;
use echo_core::domain::object_store::writer::{Installation, Intent};
use echo_core::domain::object_store::*;
use echo_core::{LibraryRootId, RelativeMediaPath};
use join_support::{
    audio, envelope, installation, song_batch, song_record, CountingStore, JoinControl,
    JoinLibraries, JoinProjection, MemoryFiles,
};
use memory::MemoryStore;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

struct Device {
    root: LibraryRootId,
    local: LibraryId,
    writer_id: Uuid,
    control: JoinControl,
    files: MemoryFiles,
    projection: JoinProjection,
    libraries: JoinLibraries,
    installation: Installation,
}

impl Device {
    fn new(root: LibraryRootId, local: LibraryId, writer_id: Uuid) -> Self {
        Self {
            root,
            local,
            writer_id,
            control: JoinControl::new(root, local),
            files: MemoryFiles::new(),
            projection: JoinProjection,
            libraries: JoinLibraries { root },
            installation: installation(root, local),
        }
    }
}

fn device(tag: u128, writer_tag: u128) -> Device {
    Device::new(
        LibraryRootId::from_uuid(Uuid::from_u128(tag)),
        LibraryId::from_uuid(Uuid::from_u128(tag + 1)),
        Uuid::from_u128(writer_tag),
    )
}

fn join<'a>(device: &'a Device, store: &'a CountingStore<'_>) -> Join<'a> {
    Join {
        control: &device.control,
        projection: &device.projection,
        libraries: &device.libraries,
        files: &device.files,
        version: store,
        content: store,
        originals: &device.files,
        root: device.root,
        installation: device.installation,
        writer_id: device.writer_id,
        device: DeviceId::from_uuid(device.writer_id),
    }
}

fn initial<'a>(device: &'a Device, store: &'a CountingStore<'_>, batch_size: usize) -> Initial<'a> {
    Initial {
        control: &device.control,
        projection: &device.projection,
        store,
        content: store,
        originals: &device.files,
        root: device.root,
        installation: device.installation,
        writer_id: device.writer_id,
        batch_size,
    }
}

fn local_seed(device: &Device, songs: &[(Uuid, String, Vec<u8>)]) -> Evidence {
    let mut records = Vec::with_capacity(songs.len());
    let mut verified = BTreeMap::new();
    for (id, path, bytes) in songs {
        device.files.put(device.root, path, bytes);
        records.push(song_record(*id, path, bytes));
        verified.insert(*id, audio(bytes));
    }
    device
        .control
        .apply(&song_batch(device.local, &records))
        .unwrap();
    Evidence {
        verified,
        uncertain: BTreeSet::new(),
    }
}

fn local_replace_song(device: &Device, id: Uuid, path: &str, bytes: &[u8]) {
    device.files.put(device.root, path, bytes);
    let record = song_record(id, path, bytes);
    device
        .control
        .apply(&song_batch(device.local, std::slice::from_ref(&record)))
        .unwrap();
}

fn local_tombstone_song(device: &Device, id: Uuid) {
    let record = PortableRecord::Tombstone(TombstoneRecord {
        object_uuid: id,
        deleted_kind: RecordKind::Song,
        revision: Revision::INITIAL,
        updated_by_device_id: DeviceId::from_uuid(device.writer_id),
        hlc: HybridLogicalClock::new(2, 0),
    });
    device
        .control
        .apply(&LibraryBatch::new(
            Uuid::new_v4(),
            device.local,
            ChangeOrigin::LocalEdit,
            vec![envelope(record)],
        ))
        .unwrap();
}

fn local_favorite(device: &Device, song: Uuid) {
    let record = PortableRecord::Favorite(FavoriteRecord {
        song_uuid: song,
        revision: Revision::INITIAL,
        updated_by_device_id: DeviceId::from_uuid(device.writer_id),
        hlc: HybridLogicalClock::new(2, 0),
        is_favorite: true,
        favorited_at: None,
    });
    device
        .control
        .apply(&LibraryBatch::new(
            Uuid::new_v4(),
            device.local,
            ChangeOrigin::LocalEdit,
            vec![envelope(record)],
        ))
        .unwrap();
}

fn local_playlist(device: &Device, playlist: Uuid, name: &str) {
    let record = PortableRecord::Playlist(PlaylistRecord {
        playlist_uuid: playlist,
        revision: Revision::INITIAL,
        updated_by_device_id: DeviceId::from_uuid(device.writer_id),
        hlc: HybridLogicalClock::new(2, 0),
        display_name: name.to_owned(),
        created_at: Some(1),
        cover_asset: None,
    });
    device
        .control
        .apply(&LibraryBatch::new(
            Uuid::new_v4(),
            device.local,
            ChangeOrigin::LocalEdit,
            vec![envelope(record)],
        ))
        .unwrap();
}

fn local_member(device: &Device, member: Uuid, playlist: Uuid, song: Uuid, position: u64) {
    let record = PortableRecord::PlaylistItem(PlaylistItemRecord {
        item_uuid: member,
        revision: Revision::INITIAL,
        updated_by_device_id: DeviceId::from_uuid(device.writer_id),
        hlc: HybridLogicalClock::new(2, 0),
        playlist_uuid: playlist,
        song_uuid: song,
        position,
        added_at: Some(10),
    });
    device
        .control
        .apply(&LibraryBatch::new(
            Uuid::new_v4(),
            device.local,
            ChangeOrigin::LocalEdit,
            vec![envelope(record)],
        ))
        .unwrap();
}

fn local_stats(device: &Device, song: Uuid, count: u64) {
    let record = PortableRecord::PlayStats(PlayStatsRecord {
        song_uuid: song,
        revision: Revision::INITIAL,
        updated_by_device_id: DeviceId::from_uuid(device.writer_id),
        hlc: HybridLogicalClock::new(2, 0),
        by_device: BTreeMap::from([(device.writer_id, count)]),
    });
    device
        .control
        .apply(&LibraryBatch::new(
            Uuid::new_v4(),
            device.local,
            ChangeOrigin::LocalEdit,
            vec![envelope(record)],
        ))
        .unwrap();
}

fn local_override(device: &Device, song: Uuid, title: &str, lyrics: Option<&str>) {
    let record = PortableRecord::Override(OverrideRecord {
        song_uuid: song,
        revision: Revision::INITIAL,
        updated_by_device_id: DeviceId::from_uuid(device.writer_id),
        hlc: HybridLogicalClock::new(2, 0),
        title: Some(title.to_owned()),
        artist: None,
        album: None,
        lyrics_text: lyrics.map(str::to_owned),
    });
    device
        .control
        .apply(&LibraryBatch::new(
            Uuid::new_v4(),
            device.local,
            ChangeOrigin::LocalEdit,
            vec![envelope(record)],
        ))
        .unwrap();
}

fn set_remote_head(store: &MemoryStore, head: Head) {
    let token = Digest::of(&head.encode().unwrap()).to_string();
    store.0.lock().unwrap().head = Some(Snapshot { head, token });
}

fn seed_initial_head(store: &MemoryStore, library_id: Uuid, writer_id: Uuid) -> Head {
    let head = Head::initial(library_id, writer_id);
    set_remote_head(store, head.clone());
    head
}

fn seed_remote_songs(
    store: &MemoryStore,
    library_id: Uuid,
    writer_id: Uuid,
    songs: &[(Uuid, Vec<u8>, String)],
    tombstones: &[Uuid],
) -> Head {
    seed_remote_library(store, library_id, writer_id, songs, tombstones, Vec::new())
}

fn seed_remote_library(
    store: &MemoryStore,
    library_id: Uuid,
    writer_id: Uuid,
    songs: &[(Uuid, Vec<u8>, String)],
    tombstones: &[Uuid],
    extra: Vec<Record>,
) -> Head {
    let mut head = Head::initial(library_id, writer_id);
    head.mode = Mode::Normal;
    head.initial_publish.complete = true;
    set_remote_head(store, head.clone());
    let seed_installation = installation(
        LibraryRootId::from_uuid(Uuid::from_u128(0x9000)),
        LibraryId::from_uuid(Uuid::from_u128(0x9001)),
    );
    let mut writer = seed_installation.start(writer_id, &head).unwrap();
    let mut catalog = Catalog::load(store).unwrap();
    let publisher = Publisher {
        store,
        writer_id,
        installation: seed_installation,
    };
    let mut all: Vec<(Uuid, Vec<u8>, String)> = songs.to_vec();
    for (index, tombstone) in tombstones.iter().enumerate() {
        let _ = index;
        all.push((*tombstone, Vec::new(), String::new()));
    }
    for chunk in all.chunks(1000) {
        let mut ids = Vec::new();
        for (id, bytes, path) in chunk {
            if bytes.is_empty() {
                let record = Record::Tombstone {
                    target: Kind::Song,
                    object_id: *id,
                    writer_id,
                    deleted_version: 1,
                };
                let key = ObjectKey::of(&record);
                let intent = Intent {
                    operation_id: Uuid::new_v4(),
                    base: catalog.get(key).cloned(),
                    local: record,
                };
                ids.push(intent.operation_id);
                writer.queue(intent).unwrap();
                continue;
            }
            let digest = Digest::of(bytes);
            let resource = Resource {
                digest,
                byte_len: bytes.len() as u64,
                resource_space_id: head.resource_space_id,
                kind: ResourceKind::Audio,
                mime: "audio/flac".into(),
                songs: vec![*id],
            };
            store
                .0
                .lock()
                .unwrap()
                .objects
                .insert(resource.key(), bytes.clone());
            let song = Record::Song {
                song_id: *id,
                audio: digest,
                path: RelativeMediaPath::new(path).unwrap(),
                added_at: 1,
                title: Some(format!("remote-{id}")),
                artist: None,
                album: None,
                lyrics: None,
                cover: None,
            };
            for record in [Record::Resource { resource }, song] {
                let key = ObjectKey::of(&record);
                let intent = Intent {
                    operation_id: Uuid::new_v4(),
                    base: catalog.get(key).cloned(),
                    local: record,
                };
                ids.push(intent.operation_id);
                writer.queue(intent).unwrap();
            }
        }
        let _prepared = publisher
            .freeze(&catalog, &mut writer, &ids, |_| Ok(()))
            .unwrap();
        let progress = publisher
            .resume(
                &mut catalog,
                &mut writer,
                Goal::Apply,
                |_| Ok(()),
                |_| Ok(()),
            )
            .unwrap();
        assert!(matches!(progress, Progress::Confirmed(_)));
    }
    if !extra.is_empty() {
        let mut ids = Vec::new();
        for record in extra {
            let key = ObjectKey::of(&record);
            let intent = Intent {
                operation_id: Uuid::new_v4(),
                base: catalog.get(key).cloned(),
                local: record,
            };
            ids.push(intent.operation_id);
            writer.queue(intent).unwrap();
        }
        let _prepared = publisher
            .freeze(&catalog, &mut writer, &ids, |_| Ok(()))
            .unwrap();
        let progress = publisher
            .resume(
                &mut catalog,
                &mut writer,
                Goal::Apply,
                |_| Ok(()),
                |_| Ok(()),
            )
            .unwrap();
        assert!(matches!(progress, Progress::Confirmed(_)));
    }
    catalog.snapshot().head.clone()
}

fn remote_remove_blob(store: &MemoryStore, head: &Head, digest: Digest) {
    store
        .0
        .lock()
        .unwrap()
        .objects
        .remove(&blob_key(head.resource_space_id, digest));
}

fn remote_restore_blob(store: &MemoryStore, head: &Head, digest: Digest, bytes: &[u8]) {
    store
        .0
        .lock()
        .unwrap()
        .objects
        .insert(blob_key(head.resource_space_id, digest), bytes.to_vec());
}

fn remote_songs(store: &MemoryStore) -> usize {
    Catalog::load(store)
        .unwrap()
        .records()
        .filter(|record| matches!(record, Record::Song { .. }))
        .count()
}

fn local_control_songs(device: &Device) -> usize {
    device
        .control
        .recover(device.root)
        .unwrap()
        .checkpoint
        .as_ref()
        .unwrap()
        .records
        .iter()
        .filter(|item| matches!(item.record(), PortableRecord::Song(_)))
        .count()
}

fn options() -> JoinOptions {
    JoinOptions::default()
}

#[path = "object_store_join/boundaries.rs"]
mod boundaries;
#[path = "object_store_join/initial.rs"]
mod initial;
#[path = "object_store_join/merge.rs"]
mod merge;
#[path = "object_store_join/restore.rs"]
mod restore;
#[path = "object_store_join/upload.rs"]
mod upload;
