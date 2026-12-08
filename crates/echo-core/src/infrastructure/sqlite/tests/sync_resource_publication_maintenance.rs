//! Maintenance only visits completed journals and never deletes staging bytes.

use super::*;

#[test]
fn completed_staging_gc_removes_only_known_empty_parents() {
    let fixture = Fixture::new();
    let (operation, _) = fixture.publish_initial();
    let journal = fixture.journal(operation);
    let path = fixture.root_path.join(&journal.items[0].staging_path);
    let parent = path.parent().unwrap();
    std::fs::create_dir_all(parent).unwrap();
    let foreign = parent
        .parent()
        .unwrap()
        .join(OperationId::new().to_string());
    std::fs::create_dir(&foreign).unwrap();
    // Even a completed journal cannot authorize deletion of unverified bytes.
    std::fs::write(&path, b"unknown bytes").unwrap();
    fixture
        .publisher
        .cleanup_completed(fixture.root, operation, fixture.database.as_ref())
        .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"unknown bytes");
    std::fs::remove_file(&path).unwrap();
    fixture
        .publisher
        .cleanup_completed(fixture.root, operation, fixture.database.as_ref())
        .unwrap();
    assert!(!parent.exists());
    assert!(
        foreign.is_dir(),
        "an unreferenced empty UUID directory is not proof of completion"
    );

    let replacement = manifest(b"new bytes", "media/track.flac");
    fixture
        .database
        .set_local_sync_resources(fixture.object, vec![replacement.clone()])
        .unwrap();
    let unfinished = fixture.prepare(&replacement);
    let unfinished_path = fixture
        .root_path
        .join(&fixture.journal(unfinished).items[0].staging_path);
    let unfinished_parent = unfinished_path.parent().unwrap();
    std::fs::create_dir_all(unfinished_parent).unwrap();
    assert!(fixture
        .publisher
        .cleanup_completed(fixture.root, unfinished, fixture.database.as_ref())
        .is_err());
    assert!(unfinished_parent.is_dir());
    assert!(fixture
        .publisher
        .cleanup_completed(LibraryRootId::new(), operation, fixture.database.as_ref())
        .is_err());
}

#[test]
fn completed_staging_selection_is_bounded_read_only_and_root_scoped() {
    let fixture = Fixture::new();
    let (operation, _) = fixture.publish_initial();
    let foreign_root = LibraryRootId::new();
    LibraryRepository::upsert(
        fixture.database.as_ref(),
        &crate::domain::entities::LibraryRoot::new(
            foreign_root,
            fixture.root_path.join("other"),
            false,
            false,
        ),
    )
    .unwrap();
    let connection = rusqlite::Connection::open(fixture.database.path()).unwrap();
    let mut expected = vec![operation];
    for index in 0..35 {
        let id = OperationId::from_uuid(uuid::Uuid::from_u128(index + 1));
        let root = if index < 32 {
            foreign_root
        } else {
            fixture.root
        };
        let complete = i64::from(index != 32);
        connection
            .execute(
                "INSERT INTO sync_remote_publications
                 SELECT ?1, ?2, object_type, object_uuid, declaration_json, publication_json, ?3
                 FROM sync_remote_publications WHERE operation_uuid=?4",
                rusqlite::params![
                    id.to_string(),
                    root.to_string(),
                    complete,
                    operation.to_string()
                ],
            )
            .unwrap();
        if root == fixture.root && complete == 1 {
            expected.push(id);
        }
    }
    expected.sort_by_key(ToString::to_string);
    let first = fixture
        .database
        .completed_remote_publications(fixture.root, None)
        .unwrap();
    assert!(first.operations.is_empty());
    assert_eq!(first.next.unwrap().as_uuid().as_u128(), 16);
    let second = fixture
        .database
        .completed_remote_publications(fixture.root, first.next)
        .unwrap();
    assert!(second.operations.is_empty());
    assert_eq!(second.next.unwrap().as_uuid().as_u128(), 32);
    let last = fixture
        .database
        .completed_remote_publications(fixture.root, second.next)
        .unwrap();
    assert_eq!(last.operations, expected);
    assert!(last.next.is_none());
    let count: i64 = connection
        .query_row("SELECT COUNT(*) FROM sync_remote_publications", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 36, "selection must not delete journals or claims");
}

#[test]
fn completed_staging_gc_accepts_history_after_replacement_and_tombstone() {
    let fixture = Fixture::new();
    let (old_operation, _) = fixture.publish_initial();
    let old_stage = fixture
        .root_path
        .join(&fixture.journal(old_operation).items[0].staging_path);
    let replacement = manifest(b"new bytes", "media/track.flac");
    fixture
        .database
        .set_local_sync_resources(fixture.object, vec![replacement.clone()])
        .unwrap();
    let new_operation = fixture.prepare(&replacement);
    fixture
        .publisher
        .stage(
            fixture.root,
            new_operation,
            0,
            &mut Cursor::new(b"new bytes"),
        )
        .unwrap();
    assert!(
        fixture
            .publisher
            .resume(fixture.root, new_operation)
            .unwrap()
            .media_ready
    );
    let new_stage = fixture
        .root_path
        .join(&fixture.journal(new_operation).items[0].staging_path);
    let old_parent = old_stage.parent().unwrap();
    std::fs::create_dir_all(old_parent).unwrap();
    assert!(RemoteResourceJournalPort::load(
        fixture.database.as_ref(),
        fixture.root,
        old_operation
    )
    .is_err());
    fixture
        .publisher
        .cleanup_completed(fixture.root, old_operation, fixture.database.as_ref())
        .unwrap();
    assert!(!old_parent.exists());

    let ObjectKey::Song(song) = fixture.object else {
        panic!("expected song fixture")
    };
    let connection = rusqlite::Connection::open(fixture.database.path()).unwrap();
    connection.execute(
        "INSERT INTO sync_object_versions(object_type,object_uuid,object_version,commit_seq,is_tombstone)
         VALUES('song',?1,999,999,1)
         ON CONFLICT(object_type,object_uuid) DO UPDATE SET is_tombstone=1",
        [song.to_string()],
    ).unwrap();
    let new_parent = new_stage.parent().unwrap();
    std::fs::create_dir_all(new_parent).unwrap();
    assert!(RemoteResourceJournalPort::load(
        fixture.database.as_ref(),
        fixture.root,
        new_operation
    )
    .is_err());
    fixture
        .publisher
        .cleanup_completed(fixture.root, new_operation, fixture.database.as_ref())
        .unwrap();
    assert!(!new_parent.exists());
}

#[test]
fn completed_staging_gc_refuses_forged_journal_and_accepts_hyphenated_parent() {
    let fixture = Fixture::new();
    let (operation, _) = fixture.publish_initial();
    let saved = fixture.journal(operation);
    let connection = rusqlite::Connection::open(fixture.database.path()).unwrap();
    let save_body =
        |journal: &RemoteResourcePublication| {
            connection.execute(
            "UPDATE sync_remote_publications SET publication_json=?1 WHERE operation_uuid=?2",
            rusqlite::params![serde_json::to_string(journal).unwrap(), operation.to_string()],
        ).unwrap();
        };
    let foreign = OperationId::new();
    let foreign_path = format!("echo/tmp/{foreign}/0");
    let foreign_dir = fixture
        .root_path
        .join(&foreign_path)
        .parent()
        .unwrap()
        .to_owned();
    std::fs::create_dir(&foreign_dir).unwrap();
    let allowed_dir = fixture.root_path.join(format!("echo/tmp/{operation}"));
    std::fs::create_dir(&allowed_dir).unwrap();

    let mut journal = saved;
    journal.items[0].staging_path = foreign_path;
    save_body(&journal);
    let clean = || {
        fixture
            .publisher
            .cleanup_completed(fixture.root, operation, fixture.database.as_ref())
    };
    assert!(clean().is_err());
    assert!(foreign_dir.is_dir());

    journal.items[0].staging_path = format!("echo/tmp/{operation}/0");
    journal.root = LibraryRootId::new();
    save_body(&journal);
    assert!(clean().is_err());
    journal.root = fixture.root;
    journal.operation = foreign;
    save_body(&journal);
    assert!(clean().is_err());
    assert!(allowed_dir.is_dir());

    journal.operation = operation;
    save_body(&journal);
    clean().unwrap();
    assert!(!allowed_dir.exists());
    assert!(foreign_dir.is_dir());
}
