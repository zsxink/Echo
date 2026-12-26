//! Scope-indexed read model. Only a verified directory replay can authorize a PUT.
use super::{storage, SqliteDatabase};
use crate::domain::library::durability::DurableStateChange;
use crate::domain::object_store::journal::{Recovery, Scope};
use crate::{error::Error, LibraryRootId};
use rusqlite::params;

impl SqliteDatabase {
    /// Read the disposable projection for one active local writer.
    pub fn object_store_recovery(
        &self,
        root: LibraryRootId,
        scope: Scope,
    ) -> Result<Option<Recovery>, Error> {
        self.with_reader(|connection| {
            let mut query = connection
                .prepare(
                    "SELECT envelope_json FROM library_recovery_records
                 WHERE library_root_uuid=?1 AND row_kind='state'
                 AND json_extract(envelope_json,'$.kind')='object_store'
                 AND json_extract(envelope_json,'$.payload.scope.shared')=?2
                 AND json_extract(envelope_json,'$.payload.scope.writer')=?3
                 AND json_extract(envelope_json,'$.payload.scope.generation')=?4
                 AND json_extract(envelope_json,'$.payload.body.fact') NOT IN ('confirmed','anchor','identity')",
                )
                .map_err(storage)?;
            let rows = query
                .query_map(
                    params![
                        root.to_string(),
                        scope.shared.to_string(),
                        scope.writer.to_string(),
                        scope.generation
                    ],
                    |row| row.get::<_, String>(0),
                )
                .map_err(storage)?;
            let states = rows
                .map(|row| {
                    serde_json::from_str::<DurableStateChange>(&row.map_err(storage)?)
                        .map_err(storage)
                })
                .collect::<Result<Vec<_>, _>>()?;
            Recovery::read(scope, &states)
        })
    }
}

impl SqliteDatabase {
    /// Disposable identity projection. Dormant or unrelated bindings give no map.
    pub fn object_store_identities(
        &self,
        root: LibraryRootId,
        scope: Scope,
    ) -> Result<Option<crate::domain::object_store::identity::IdentityMap>, Error> {
        self.with_reader(|connection| {
            let mut query = connection
                .prepare(
                    "SELECT envelope_json FROM library_recovery_records
                WHERE library_root_uuid=?1 AND row_kind='state'
                AND json_extract(envelope_json,'$.kind')='object_store'
                AND json_extract(envelope_json,'$.payload.scope.shared')=?2
                AND json_extract(envelope_json,'$.payload.scope.generation')=?3
                AND json_extract(envelope_json,'$.payload.body.fact') IN ('binding','identity')",
                )
                .map_err(storage)?;
            let rows = query
                .query_map(
                    params![root.to_string(), scope.shared.to_string(), scope.generation],
                    |row| row.get::<_, String>(0),
                )
                .map_err(storage)?;
            let states = rows
                .map(|row| {
                    serde_json::from_str::<DurableStateChange>(&row.map_err(storage)?)
                        .map_err(storage)
                })
                .collect::<Result<Vec<_>, _>>()?;
            crate::domain::object_store::identity::IdentityMap::read(root, scope, &states)
        })
    }
}
