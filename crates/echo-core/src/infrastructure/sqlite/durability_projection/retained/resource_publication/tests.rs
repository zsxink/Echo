//! A completed publication receipt is superseded by a retained location.
//!
//! The receipt names the object it published. The retained set is narrowed by
//! that name and by the key of every candidate, so the payload of a retained
//! state is read only when its key can match the receipt.
use super::*;
use crate::domain::{
    ids::{PlaylistId, SongId},
    library::durability::{DurableResource, StateKey, StateKind},
    sync::ResourceDigest,
};
use crate::infrastructure::sqlite::connection::apply_migrations;
use rusqlite::{params, Connection};
use serde_json::json;

/// The resource both publication facts describe.
const MEDIA_PATH: &str = "media/track.flac";

/// One published resource, described the way both publication facts describe it.
fn publication_body(
    root: LibraryRootId,
    operation: uuid::Uuid,
    object: ObjectKey,
    completed: bool,
) -> serde_json::Value {
    let manifest = SharedResourceManifest::new(
        SharedResourceKind::Audio,
        ResourceDigest::from_bytes([4; 32]),
        12,
        "audio/flac".into(),
        MEDIA_PATH,
    )
    .expect("manifest");
    let stage = if completed { "Completed" } else { "Planned" };
    json!({
        "root": root,
        "operation": operation,
        "object": object,
        "items": [{
            "target": {"manifest": manifest, "expected_old_digest": null},
            "stage": stage,
            "staging_path": format!("echo/tmp/{}/0", operation.simple()),
            "local_path": MEDIA_PATH,
            "old_path": null,
        }],
        "completed": completed,
    })
}

/// A completed publication receipt about one object.
fn receipt(root: LibraryRootId, operation: uuid::Uuid, object: ObjectKey) -> DurableStateChange {
    let body = publication_body(root, operation, object, true);
    let key = StateKey {
        namespace: StateNamespace::LegacyEvidence { source_root: root },
        target: StateTarget::Publication {
            operation_id: operation,
        },
    };
    DurableStateChange::scoped(
        key,
        json!({
            "schema": "echo.sync.resource-publication.v2",
            "operation": operation,
            "publication": body,
            "original_body": body.to_string(),
            "completed": true,
        }),
    )
    .expect("receipt")
}

/// The current location of one object, owned by one library.
fn location(
    root: LibraryRootId,
    library: LibraryId,
    operation: uuid::Uuid,
    object: ObjectKey,
) -> DurableStateChange {
    let body = publication_body(root, operation, object, true);
    let key = StateKey {
        namespace: StateNamespace::Library {
            library_id: library,
        },
        target: StateTarget::ResourceLocation { object },
    };
    DurableStateChange::scoped(
        key,
        json!({
            "schema": "echo.library.resource-location.v1",
            "operation": operation,
            "publication": body,
            "original_body": body.to_string(),
            "completed": true,
        }),
    )
    .expect("location")
}

/// The verified resource the publication names.
fn resource() -> DurableResource {
    DurableResource {
        relative_path: MEDIA_PATH.into(),
        content_hash: ResourceDigest::from_bytes([4; 32]).to_hex(),
        byte_length: 12,
    }
}

/// The retained catalog a projection reads.
fn retained(
    states: Vec<DurableStateChange>,
    resources: Vec<DurableResource>,
) -> LibraryRecoveryRecords {
    LibraryRecoveryRecords {
        records: vec![],
        state: states,
        resources,
    }
}

/// A migrated projection database.
fn connection() -> Connection {
    let mut connection = Connection::open_in_memory().expect("connection");
    apply_migrations(&mut connection).expect("migrations");
    connection
}

/// One local library root.
fn library_root(connection: &Connection, root: LibraryRootId) {
    connection
        .execute(
            "INSERT OR IGNORE INTO library_roots(uuid,absolute_path,normalized_path_key,created_at,updated_at) VALUES(?1,?2,?3,0,0)",
            params![
                root.to_string(),
                format!("/library/{root}"),
                root.to_string()
            ],
        )
        .expect("library root");
}

/// One local song row, owned by one root.
fn song_row(connection: &Connection, root: LibraryRootId, id: SongId, hash: Option<&str>) {
    library_root(connection, root);
    let path = RelativeMediaPath::new(MEDIA_PATH).expect("path");
    connection
        .execute(
            "INSERT INTO songs(uuid,library_root_uuid,relative_path,normalized_relative_path,blake3_hash,file_size,added_at,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,0,0,0)",
            params![
                id.to_string(),
                root.to_string(),
                MEDIA_PATH,
                path.identity_key(),
                hash,
                12_i64
            ],
        )
        .expect("song row");
}

#[test]
fn a_publication_receipt_is_superseded_by_its_retained_location() {
    let connection = Connection::open_in_memory().expect("connection");
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let object = ObjectKey::Song(SongId::new());
    let receipt = receipt(LibraryRootId::new(), uuid::Uuid::new_v4(), object);
    let location = location(LibraryRootId::new(), library, uuid::Uuid::new_v4(), object);
    let retained = retained(vec![receipt.clone(), location], vec![resource()]);
    let unresolved = project(
        &connection,
        LibraryRootId::new(),
        Some(library),
        &receipt,
        &retained,
    )
    .expect("projection");
    assert_eq!(
        unresolved, None,
        "a verified current location supersedes the receipt"
    );
}

#[test]
fn a_publication_receipt_without_a_complete_location_stays_unresolved() {
    let connection = Connection::open_in_memory().expect("connection");
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let object = ObjectKey::Song(SongId::new());
    let receipt = receipt(LibraryRootId::new(), uuid::Uuid::new_v4(), object);
    // The location is retained, but its resource set is not: the publication is
    // not complete, so the receipt keeps its unresolved marker.
    let retained = retained(
        vec![
            receipt.clone(),
            location(LibraryRootId::new(), library, uuid::Uuid::new_v4(), object),
        ],
        vec![],
    );
    let unresolved = project(
        &connection,
        LibraryRootId::new(),
        Some(library),
        &receipt,
        &retained,
    )
    .expect("projection");
    assert_eq!(
        unresolved,
        Some(Reason::RequiresStateRecovery),
        "an incomplete location does not supersede the receipt"
    );
}

#[test]
fn the_retained_set_is_narrowed_by_the_receipt_object() {
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let other_library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let object = ObjectKey::Song(SongId::new());
    let other = ObjectKey::Song(SongId::new());
    let receipt = receipt(LibraryRootId::new(), uuid::Uuid::new_v4(), object);
    let location = location(LibraryRootId::new(), library, uuid::Uuid::new_v4(), object);

    assert!(
        !names_object(&receipt, Some(library), Some(&object)),
        "a receipt is not a location"
    );
    assert!(
        !names_object(&location, Some(other_library), Some(&object)),
        "another library's location is not this receipt's location"
    );
    assert!(
        names_object(&location, Some(library), None),
        "a receipt whose object cannot be read keeps the wider search"
    );
    assert!(
        !names_object(&location, Some(library), Some(&other)),
        "another object's location is not this receipt's location"
    );
}

#[test]
fn a_location_of_another_kind_is_not_this_receipts_location() {
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let object = ObjectKey::Song(SongId::new());
    // A retained fact that claims this library but names another kind of
    // target cannot be the location this receipt is about.
    let other = DurableStateChange {
        kind: StateKind::Confirmed,
        id: uuid::Uuid::nil(),
        payload: json!({}).into(),
        key: Some(StateKey {
            namespace: StateNamespace::Library {
                library_id: library,
            },
            target: StateTarget::Confirmed { object },
        }),
    };
    assert!(
        !names_object(&other, Some(library), Some(&object)),
        "a fact of another kind is not this receipt's location"
    );
}

#[test]
fn a_location_without_a_publication_payload_is_not_a_receipt() {
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let object = ObjectKey::Song(SongId::new());
    let location = location(LibraryRootId::new(), library, uuid::Uuid::new_v4(), object);
    let retained = retained(vec![location.clone()], vec![resource()]);
    assert!(
        !receipt_has_current_location(&location, Some(library), &retained).expect("receipt"),
        "a location fact is not a publication receipt"
    );
}

#[test]
fn a_location_without_its_library_is_an_invalid_fact() {
    let connection = connection();
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let object = ObjectKey::Song(SongId::new());
    let location = location(LibraryRootId::new(), library, uuid::Uuid::new_v4(), object);
    let retained = retained(vec![location.clone()], vec![resource()]);
    let outcome = project(
        &connection,
        LibraryRootId::new(),
        None,
        &location,
        &retained,
    )
    .expect("projection");
    assert_eq!(
        outcome,
        Some(Reason::InvalidStateFact),
        "a location is projected under its own library"
    );
}

#[test]
fn a_location_without_its_song_stays_unresolved() {
    let connection = connection();
    let root = LibraryRootId::new();
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let object = ObjectKey::Song(SongId::new());
    let location = location(root, library, uuid::Uuid::new_v4(), object);
    let retained = retained(vec![location.clone()], vec![resource()]);
    let outcome =
        project(&connection, root, Some(library), &location, &retained).expect("projection");
    assert_eq!(
        outcome,
        Some(Reason::MissingSong),
        "a location without its song cannot be trusted"
    );
}

#[test]
fn a_location_without_its_playlist_stays_unresolved() {
    let connection = connection();
    let root = LibraryRootId::new();
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let object = ObjectKey::Playlist(PlaylistId::new());
    let location = location(root, library, uuid::Uuid::new_v4(), object);
    let retained = retained(vec![location.clone()], vec![resource()]);
    let outcome =
        project(&connection, root, Some(library), &location, &retained).expect("projection");
    assert_eq!(
        outcome,
        Some(Reason::MissingPlaylist),
        "a location without its playlist cannot be trusted"
    );
}

#[test]
fn a_location_of_an_object_without_a_parent_needs_state_recovery() {
    let connection = connection();
    let root = LibraryRootId::new();
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let object = ObjectKey::LibraryRoot(root.as_uuid());
    let location = location(root, library, uuid::Uuid::new_v4(), object);
    let retained = retained(vec![location.clone()], vec![resource()]);
    let outcome =
        project(&connection, root, Some(library), &location, &retained).expect("projection");
    assert_eq!(
        outcome,
        Some(Reason::RequiresStateRecovery),
        "an object kind with no parent rule needs a specialized recovery"
    );
}

#[test]
fn a_location_without_its_verified_resource_stays_unresolved() {
    let connection = connection();
    let root = LibraryRootId::new();
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let song = SongId::new();
    let object = ObjectKey::Song(song);
    song_row(
        &connection,
        root,
        song,
        Some(&ResourceDigest::from_bytes([4; 32]).to_hex()),
    );
    let location = location(root, library, uuid::Uuid::new_v4(), object);
    // The song exists, but no verified resource backs the publication.
    let retained = retained(vec![location.clone()], vec![]);
    let outcome =
        project(&connection, root, Some(library), &location, &retained).expect("projection");
    assert_eq!(
        outcome,
        Some(Reason::MissingSyncDependency),
        "a location without its verified resource stays unresolved"
    );
}

#[test]
fn a_location_whose_song_hash_differs_stays_unresolved() {
    let connection = connection();
    let root = LibraryRootId::new();
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let song = SongId::new();
    let object = ObjectKey::Song(song);
    song_row(
        &connection,
        root,
        song,
        Some(&ResourceDigest::from_bytes([9; 32]).to_hex()),
    );
    let location = location(root, library, uuid::Uuid::new_v4(), object);
    let retained = retained(vec![location.clone()], vec![resource()]);
    let outcome =
        project(&connection, root, Some(library), &location, &retained).expect("projection");
    assert_eq!(
        outcome,
        Some(Reason::MissingSyncDependency),
        "a location whose song holds another digest stays unresolved"
    );
}

#[test]
fn a_location_published_under_another_root_is_a_conflict() {
    let connection = connection();
    let root = LibraryRootId::new();
    let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
    let song = SongId::new();
    let object = ObjectKey::Song(song);
    song_row(
        &connection,
        root,
        song,
        Some(&ResourceDigest::from_bytes([4; 32]).to_hex()),
    );
    let operation = uuid::Uuid::new_v4();
    let location = location(root, library, operation, object);
    // The same operation was already published by another root.
    let other_root = LibraryRootId::new();
    library_root(&connection, other_root);
    connection
        .execute(
            "INSERT INTO sync_remote_publications(operation_uuid,local_root_uuid,object_type,object_uuid,declaration_json,publication_json,completed) VALUES(?1,?2,'song',?3,'[]','{}',1)",
            params![
                operation.to_string(),
                other_root.to_string(),
                song.to_string()
            ],
        )
        .expect("publication");
    let retained = retained(vec![location.clone()], vec![resource()]);
    let outcome =
        project(&connection, root, Some(library), &location, &retained).expect("projection");
    assert_eq!(
        outcome,
        Some(Reason::IdentityConflict),
        "an operation published by another root is a conflict"
    );
}
