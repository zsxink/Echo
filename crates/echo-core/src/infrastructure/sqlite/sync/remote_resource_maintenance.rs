//! Read-only completed journal evidence and bounded staging selection.

use rusqlite::{Connection, OptionalExtension};

use crate::application::ports::{
    CompletedRemotePublicationPage, CompletedRemotePublicationReader, RemoteResourcePublication,
};

use super::{params, storage, Error, LibraryRootId, OperationId, SqliteDatabase};

const JOURNAL_SCAN_LIMIT: usize = 16;
const SCAN_SQL: &str = "SELECT operation_uuid, local_root_uuid=?1 AND completed=1
     FROM sync_remote_publications WHERE operation_uuid>?2
     ORDER BY operation_uuid LIMIT ?3";

impl CompletedRemotePublicationReader for SqliteDatabase {
    fn load_completed(
        &self,
        root: LibraryRootId,
        operation: OperationId,
    ) -> Result<RemoteResourcePublication, Error> {
        self.with_reader(|connection| {
            let json: Option<String> = connection
                .query_row(
                    "SELECT publication_json FROM sync_remote_publications \
                     WHERE operation_uuid=?1 AND local_root_uuid=?2 AND completed=1",
                    params![operation.to_string(), root.to_string()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage)?;
            let json =
                json.ok_or_else(|| Error::conflict("unknown completed resource publication"))?;
            serde_json::from_str(&json)
                .map_err(|_| Error::conflict("completed resource publication is malformed"))
        })
    }
}

impl SqliteDatabase {
    /// Scan at most sixteen journal rows and return only this root's completed
    /// operations. An empty result can still have an exclusive continuation.
    ///
    /// # Errors
    /// Reports reader, storage and invalid operation identity errors.
    pub fn completed_remote_publications(
        &self,
        root: LibraryRootId,
        after: Option<OperationId>,
    ) -> Result<CompletedRemotePublicationPage, Error> {
        self.with_reader(|connection| scan_completed(connection, root, after))
    }
}

fn scan_completed(
    connection: &Connection,
    root: LibraryRootId,
    after: Option<OperationId>,
) -> Result<CompletedRemotePublicationPage, Error> {
    // The root/completion predicate is a projection, so LIMIT bounds rows
    // visited in the primary-key index even when all rows belong elsewhere.
    let mut statement = connection.prepare(SCAN_SQL).map_err(storage)?;
    let mut cursor = None;
    let mut count = 0;
    let mut operations = Vec::new();
    let rows = statement
        .query_map(
            params![
                root.to_string(),
                after.map(|id| id.to_string()).unwrap_or_default(),
                JOURNAL_SCAN_LIMIT,
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
        )
        .map_err(storage)?;
    for row in rows {
        let (id, matches_root) = row.map_err(storage)?;
        let id = id.parse().map_err(storage)?;
        count += 1;
        cursor = Some(id);
        if matches_root {
            operations.push(id);
        }
    }
    Ok(CompletedRemotePublicationPage {
        operations,
        next: cursor.filter(|_| count == JOURNAL_SCAN_LIMIT),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_matching_rows_do_not_scan_the_remaining_journal() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE sync_remote_publications (
                operation_uuid TEXT PRIMARY KEY NOT NULL,
                local_root_uuid TEXT NOT NULL,
                completed INTEGER NOT NULL
            );
            WITH RECURSIVE n(value) AS (
                SELECT 1 UNION ALL SELECT value+1 FROM n WHERE value<4096
            )
            INSERT INTO sync_remote_publications
            SELECT printf('%08x-0000-0000-0000-000000000000',value),'foreign',1 FROM n;",
            )
            .unwrap();
        let mut statement = connection.prepare(SCAN_SQL).unwrap();
        let matches = statement
            .query_map(params!["requested", "", JOURNAL_SCAN_LIMIT], |row| {
                row.get::<_, bool>(1)
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(matches, vec![false; JOURNAL_SCAN_LIMIT]);
        let steps = statement.get_status(rusqlite::StatementStatus::VmStep);
        assert!(
            steps < 512,
            "bounded primary-key scan used {steps} VM instructions"
        );
    }
}
