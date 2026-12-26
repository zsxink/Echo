//! T19 exercises the real SQLite edit and replay adapters on independent roots.
use super::{
    ControlPlanePort, DeviceIdProvider, Digest, Direction, Fixture, Head, Journal,
    LibraryRepository, LibraryRoot, MemoryStore, ObjectKey, Record, Recovery, SqliteDatabase, Uuid,
    A, OTHER,
};
use echo_core::application::artist_cover::{resolve_artist_cover, set_artist_cover};
use echo_core::application::object_store::{
    incremental::{ArtistChoice, Error, Incremental, OriginalStatus},
    publication::{PublishError, Publisher},
};
use echo_core::application::ports::object_store::{ContentStore, Start, StoreError};
use echo_core::application::ports::{CoverCache, CoverRepository};
use echo_core::domain::library::durability::{ArtistCoverState, StateKind};
use echo_core::domain::object_store::merge::{Conflict, Field};
use echo_core::domain::object_store::{Cover, Kind, ProtocolError};
use echo_core::domain::text::normalized_key;
use echo_core::infrastructure::metadata::DiskCoverCache;
use std::io::{Cursor, Read};
use std::sync::Arc;

fn png(red: u8) -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(4, 4, image::Rgba([red, 50, 50, 255]));
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

fn pair(before: impl FnOnce(&Fixture)) -> (Fixture, Fixture) {
    let mut a = Fixture::new(&[]);
    let (b, state) = Fixture::unbound(&[], &a.catalog.snapshot().head, OTHER);
    a.db.configure_library_control(Arc::new(a.control.clone()));
    b.db.configure_library_control(Arc::new(b.control.clone()));
    before(&b);
    b.journal().commit(None, &state, b.batch()).unwrap();
    a.publish(&[], &[], true);
    assert_ne!(a.scope.local, b.scope.local);
    (a, b)
}

fn edit(f: &Fixture, key: &str, bytes: Option<&[u8]>) {
    set_artist_cover(
        &f.control,
        &f.db,
        f.root,
        key,
        bytes,
        bytes.map(|_| "image/png"),
        f.db.current_device_id(),
    )
    .unwrap();
}

fn admit(f: &Fixture, store: &MemoryStore, count: usize) -> Incremental {
    let mut pass = Incremental::open(&f.journal(), store).unwrap();
    assert_eq!(
        pass.admit_edits(&f.journal(), f.db.current_device_id())
            .unwrap(),
        count
    );
    pass
}

fn send(pass: Incremental, f: &Fixture, store: &MemoryStore, uploads: usize) -> Incremental {
    let publisher = Publisher {
        store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let mut sent = 0;
    let pass = pass
        .publish_ready(&f.journal(), &publisher, |image| {
            if store.open(image, Start::Beginning).is_err() {
                let bytes = f
                    .control
                    .durability()
                    .unwrap()
                    .read_asset(f.root, &image.digest.to_string())
                    .unwrap()
                    .unwrap();
                store.create(image, &mut Cursor::new(bytes))?;
                sent += 1;
            }
            Ok(OriginalStatus::Verified)
        })
        .unwrap();
    assert_eq!(sent, uploads);
    assert!(!pass.has_pending());
    pass
}

fn receive_images(pass: &mut Incremental, f: &Fixture, store: &MemoryStore) -> usize {
    let mut fetched = 0;
    while let Ok(Some(group)) = pass.incoming() {
        if group.kind != Kind::Resource {
            break;
        }
        for record in group.records {
            let Record::Resource { resource } = record else {
                panic!("expected image index")
            };
            let mut bytes = vec![];
            store
                .open(&resource, Start::Beginning)
                .unwrap()
                .reader
                .read_to_end(&mut bytes)
                .unwrap();
            assert_eq!(
                f.control
                    .durability()
                    .unwrap()
                    .write_asset(f.root, &bytes)
                    .unwrap(),
                resource.digest.to_string()
            );
            fetched += 1;
        }
        assert!(pass
            .apply_next(&f.journal(), |_, _| Ok(Some(f.batch())))
            .unwrap());
    }
    fetched
}

fn receive(pass: &mut Incremental, f: &Fixture) {
    while pass
        .apply_next(&f.journal(), |_, _| Ok(Some(f.batch())))
        .unwrap()
    {}
}

fn conflict(pass: &Incremental) -> Box<Conflict> {
    let Err(Error::Publish(PublishError::Conflict(conflict))) = pass.incoming() else {
        panic!("expected a retained cover conflict")
    };
    assert_eq!(conflict.fields, [Field::Cover]);
    conflict
}

fn record(library_id: Uuid, key: &str, cover: Cover) -> Record {
    Record::ArtistCover {
        library_id,
        artist_key: key.into(),
        cover,
    }
}

#[test]
fn t19_shared_original_rebuilds_local_identity_and_thumbnail_then_clear_survives_replay() {
    let (a, b) = pair(|_| {});
    let bytes = png(1);
    let key = normalized_key(" Ｓtraße ");
    assert_eq!(key, normalized_key("STRASSE"));
    let image = Digest::of(&bytes);
    let cover = Cover::Set { image };
    edit(&a, &key, Some(&bytes));
    edit(&a, "other", Some(&bytes));
    let mut sent = send(admit(&a, &a.store, 2), &a, &a.store, 1);
    let shared = record(a.scope.shared, &key, cover);
    assert_eq!(sent.catalog().get(ObjectKey::of(&shared)), Some(&shared));
    assert_eq!(sent.catalog().records().count(), 3);
    let map = b.journal().identities().unwrap();
    let local = record(b.scope.local.as_uuid(), &key, cover);
    assert_eq!(map.translate(Direction::Inbound, &shared).unwrap(), local);
    assert_eq!(map.translate(Direction::Outbound, &local).unwrap(), shared);
    assert!(map
        .translate(
            Direction::Outbound,
            &record(a.scope.local.as_uuid(), &key, cover)
        )
        .is_err());
    assert!(map
        .translate(Direction::Inbound, &record(a.scope.shared, "Straße", cover))
        .is_err());
    for data in a.store.0.lock().unwrap().objects.values() {
        let wire = String::from_utf8_lossy(data);
        assert!(!wire.contains(&a.scope.local.as_uuid().to_string()));
        assert!(!wire.contains("echo/assets/") && !wire.contains("artist_edit"));
    }
    let mut pass = admit(&b, &a.store, 0);
    assert_eq!(receive_images(&mut pass, &b, &a.store), 1);
    receive(&mut pass, &b);
    assert!(pass.finish(&b.journal(), &a.store, true).unwrap());
    let cache = DiskCoverCache::new(b.dir.path().join("covers")).unwrap();
    let original = b.db.artist_cover_original(b.root, &key).unwrap().unwrap();
    let cached = resolve_artist_cover(&b.control, &cache, b.root, Some(&original), None)
        .unwrap()
        .unwrap();
    cache.gc(&[]).unwrap();
    assert!(cache.get(&cached).unwrap().is_none());
    let fresh = SqliteDatabase::open(b.dir.path().join("empty-db")).unwrap();
    LibraryRepository::upsert(
        &fresh,
        &LibraryRoot::new(b.root, b.dir.path().join("local"), true, true),
    )
    .unwrap();
    let rebuilt = Journal {
        projection: &fresh,
        ..b.journal()
    };
    rebuilt.recover().unwrap();
    assert_eq!(
        fresh.object_store_identities(b.root, b.scope).unwrap(),
        Some(map)
    );
    let asset = fresh.artist_cover_original(b.root, &key).unwrap().unwrap();
    assert_eq!(asset, original);
    assert_eq!(
        resolve_artist_cover(&b.control, &cache, b.root, Some(&asset), None).unwrap(),
        Some(cached.clone())
    );
    assert_eq!(cache.get(&cached).unwrap(), Some(bytes.clone()));
    assert!(cache.thumbnail(&cached, false).unwrap().is_some());
    let before = a.store.0.lock().unwrap().head.clone();
    edit(&a, &key, None);
    sent = sent.refresh(&a.journal(), &a.store).unwrap();
    assert_eq!(
        sent.admit_edits(&a.journal(), a.db.current_device_id())
            .unwrap(),
        1
    );
    send(sent, &a, &a.store, 0);
    pass = pass.refresh(&b.journal(), &a.store).unwrap();
    receive(&mut pass, &b);
    assert!(b.db.artist_cover_key(b.root, &key).unwrap().is_none());
    assert_eq!(
        b.db.artist_cover_original(b.root, "other").unwrap(),
        Some(original)
    );
    assert_eq!(
        b.control
            .durability()
            .unwrap()
            .read_asset(b.root, &image.to_string())
            .unwrap(),
        Some(bytes)
    );
    a.store.0.lock().unwrap().head = before;
    assert!(Incremental::open(&b.journal(), &a.store).is_err());
    rebuilt.recover().unwrap();
    assert!(fresh.artist_cover_original(b.root, &key).unwrap().is_none());
}

#[test]
fn t19_first_join_clear_and_later_set_require_explicit_decisions() {
    let (a, b) = pair(|b| edit(b, "artist", None));
    let first = png(3);
    edit(&a, "artist", Some(&first));
    send(admit(&a, &a.store, 1), &a, &a.store, 1);
    let mut pass = admit(&b, &a.store, 1);
    receive_images(&mut pass, &b, &a.store);
    let review = conflict(&pass);
    assert!(review.base.is_none());
    assert_eq!(
        review.local,
        Some(record(a.scope.shared, "artist", Cover::Clear {}))
    );
    pass = Incremental::open(&b.journal(), &a.store).unwrap();
    assert_eq!(conflict(&pass), review);
    pass.resolve_artist_cover(&b.journal(), &a.store, &review, ArtistChoice::Remote)
        .unwrap();
    receive(&mut pass, &b);
    assert!(!pass.has_pending());
    assert_eq!(
        b.db.artist_cover_original(b.root, "artist")
            .unwrap()
            .unwrap()
            .content_hash,
        Digest::of(&first).to_string()
    );
    edit(&b, "artist", Some(&png(4)));
    edit(&a, "artist", None);
    send(admit(&a, &a.store, 1), &a, &a.store, 0);
    let mut pass = admit(&b, &a.store, 1);
    let next = conflict(&pass);
    assert_eq!(next.base, review.remote);
    assert_eq!(next.remote, review.local);
    assert!(pass
        .resolve_artist_cover(&b.journal(), &a.store, &review, ArtistChoice::Local)
        .is_err());
    pass.resolve_artist_cover(&b.journal(), &a.store, &next, ArtistChoice::Local)
        .unwrap();
    receive(&mut pass, &b);
    let sent = send(pass, &b, &a.store, 1);
    let chosen = next.local.unwrap();
    assert_eq!(sent.catalog().get(ObjectKey::of(&chosen)), Some(&chosen));
}

#[test]
fn t19_no_after_image_substitution_missing_original_is_repair_and_other_bindings_are_isolated() {
    let (a, b) = pair(|_| {});
    let bytes = png(7);
    let image = Digest::of(&bytes);
    edit(&a, "artist", Some(&bytes));
    let path = a
        .dir
        .path()
        .join("local/echo/assets")
        .join(image.to_string());
    std::fs::remove_file(&path).unwrap();
    let mut pass = Incremental::open(&a.journal(), &a.store).unwrap();
    assert!(
        matches!(pass.admit_edits(&a.journal(), a.db.current_device_id()), Err(Error::ArtistRepair { library_id, image: id }) if library_id == a.scope.shared && id == image)
    );
    assert!(pass.has_pending());
    std::fs::write(&path, &bytes).unwrap();
    send(admit(&a, &a.store, 1), &a, &a.store, 1);
    let mut pass = admit(&b, &a.store, 0);
    assert!(pass
        .apply_next(&b.journal(), |_, _| Ok(Some(b.batch())))
        .unwrap());
    assert!(
        matches!(pass.apply_next(&b.journal(), |_, _| Ok(Some(b.batch()))), Err(Error::ArtistRepair { image: id, .. }) if id == image)
    );
    assert!(pass.has_pending());
    let durable = b.control.durability().unwrap();
    assert!(!durable
        .recover(b.root)
        .unwrap()
        .states()
        .any(|s| s.kind == StateKind::ArtistCover));
    durable.write_asset(b.root, &bytes).unwrap();
    for digest in [None, Some(Digest::of(&png(8)))] {
        let mut fake = b.batch();
        let asset = digest.map(|hash| echo_core::domain::library::PortableAssetReference {
            content_hash: hash.to_string(),
            byte_len: bytes.len() as u64,
            mime: "image/png".into(),
        });
        fake.state.push(
            ArtistCoverState::new(b.scope.local, "artist".into(), asset)
                .unwrap()
                .into_change()
                .unwrap(),
        );
        assert!(matches!(
            pass.apply_next(&b.journal(), |_, _| Ok(Some(fake))),
            Err(Error::Pending)
        ));
    }
    receive(&mut pass, &b);
    b.journal().suspend(pass.state()).unwrap();
    let other = Head::initial(Uuid::new_v4(), A);
    let state = Recovery::new(
        b.scope.local,
        b.journal().installation.start(OTHER, &other).unwrap(),
    );
    let j = Journal {
        scope: state.scope,
        ..b.journal()
    };
    j.commit(None, &state, b.batch()).unwrap();
    assert!(j.recover().unwrap().unwrap().artist_edits.is_empty());
    let foreign = record(a.scope.shared, "artist", Cover::Set { image });
    assert_ne!(
        foreign.key(),
        record(other.library_id, "artist", Cover::Set { image }).key()
    );
    assert!(j
        .identities()
        .unwrap()
        .translate(Direction::Inbound, &foreign)
        .is_err());
    assert!(Incremental::open(&j, &a.store).is_err());
}

#[test]
fn t19_missing_shared_image_blocks_only_its_own_edits_across_restart() {
    let (a, _) = pair(|_| {});
    let bytes = png(9);
    let image = Digest::of(&bytes);
    for key in ["one", "two"] {
        edit(&a, key, Some(&bytes));
    }
    edit(&a, "three", None);
    a.edit_playlist();
    let path = a
        .dir
        .path()
        .join("local/echo/assets")
        .join(image.to_string());
    std::fs::remove_file(&path).unwrap();
    let mut pass = Incremental::open(&a.journal(), &a.store).unwrap();
    let report = pass
        .admit_edits_with_repairs(&a.journal(), a.db.current_device_id())
        .unwrap();
    assert_eq!(report.admitted, 2);
    assert_eq!(report.artist_repairs, [image].into());
    let publisher = Publisher {
        store: &a.store,
        writer_id: a.scope.writer,
        installation: a.journal().installation,
    };
    let pass = pass
        .publish_ready(&a.journal(), &publisher, |_| panic!("unavailable original"))
        .unwrap();
    assert!(pass.has_pending());
    let clear = record(a.scope.shared, "three", Cover::Clear {});
    assert_eq!(pass.catalog().get(ObjectKey::of(&clear)), Some(&clear));
    assert!(pass
        .catalog()
        .get(ObjectKey::uuid(Kind::Playlist, OTHER))
        .is_some());
    assert_eq!(pass.catalog().records().count(), 2);
    let mut pass = Incremental::open(&a.journal(), &a.store).unwrap();
    assert_eq!(pass.state().artist_edits.len(), 2);
    assert!(
        matches!(pass.admit_edits(&a.journal(), a.db.current_device_id()), Err(Error::ArtistRepair { image: id, .. }) if id == image)
    );
    std::fs::write(path, &bytes).unwrap();
    let pass = send(admit(&a, &a.store, 2), &a, &a.store, 1);
    assert_eq!(pass.catalog().records().count(), 5);
}

#[test]
fn t19_a_successor_cannot_drop_the_clear_marker() {
    let (a, _) = pair(|_| {});
    edit(&a, "artist", None);
    let pass = send(admit(&a, &a.store, 1), &a, &a.store, 0);
    let catalog = pass.catalog();
    let mut next = catalog.snapshot().head.next().unwrap();
    let writer = next
        .receipts
        .iter_mut()
        .find(|r| r.writer_id == a.scope.writer)
        .unwrap();
    writer.batch_id += 1;
    writer.result_version = next.version;
    writer.intent_hash = Digest::of(b"remove clear evidence");
    let marker = record(a.scope.shared, "artist", Cover::Clear {});
    let key = ObjectKey::of(&marker);
    assert_eq!(catalog.get(key), Some(&marker));
    assert!(matches!(
        catalog.prepare(&a.store, next, [super::Change::Remove(key)]),
        Err(StoreError::Protocol(ProtocolError::Transition))
    ));
}
