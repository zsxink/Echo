use super::*;

fn table_columns(connection: &Connection, table: &str) -> Vec<String> {
    connection
        .prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")
        .unwrap()
        .query_map([table], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn migration_0032_rolls_back_partially_created_tables_and_preserves_clone_layouts() {
    let directory = tempfile::tempdir().unwrap();
    let mut connection = open_writer(&directory.path().join("v31.sqlite")).unwrap();
    connection.execute_batch("CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, checksum TEXT NOT NULL, applied_at INTEGER NOT NULL);").unwrap();
    let index = MIGRATIONS
        .iter()
        .position(|(version, _)| *version == 32)
        .unwrap();
    let (prior, subsequent) = MIGRATIONS.split_at(index);
    let migration = &subsequent[0];
    apply_migration_set(&mut connection, prior).unwrap();
    connection
        .execute(
            "INSERT INTO sync_state(key,value) VALUES('migration-fixture','original')",
            [],
        )
        .unwrap();
    let invalid = format!("{}\nINSERT INTO missing_table VALUES (1);", migration.1);
    assert!(apply_migration_set(&mut connection, &[(32, &invalid)]).is_err());
    assert!(table_columns(&connection, "sync_snapshot_baselines").is_empty());
    assert!(table_columns(&connection, "recovery_sync_snapshot_baseline_records").is_empty());
    apply_migrations(&mut connection).unwrap();
    let changes = connection.total_changes();
    apply_migrations(&mut connection).unwrap();
    assert_eq!(connection.total_changes(), changes);
    assert_eq!(
        connection
            .query_row(
                "SELECT value FROM sync_state WHERE key='migration-fixture'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "original"
    );
    for table in ["sync_snapshot_baselines", "sync_snapshot_baseline_records"] {
        let live = table_columns(&connection, table);
        assert!(!live.is_empty());
        for (prefix, owner) in [("archived", "context_root"), ("recovery", "recovery_id")] {
            let clone = table_columns(&connection, &format!("{prefix}_{table}"));
            assert_eq!(
                clone.split_first(),
                Some((&owner.to_owned(), live.as_slice()))
            );
        }
    }
}
