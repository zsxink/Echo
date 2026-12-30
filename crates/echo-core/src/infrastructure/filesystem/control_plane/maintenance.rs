//! Infrastructure implementation of maintenance cleanup ports.

use super::super::portable_migration as migration;
use super::RootControlPlane;
use crate::application::ports::MaintenanceCleanupPort;
use crate::domain::ids::LibraryRootId;
use crate::domain::library::{
    PortableRecord, PortableRecordDocument, RecordKind, SnapshotOrphanCollection,
};
use crate::domain::object_store::cleanup::{RemovalInventory, TombstoneCandidate};
use crate::error::Error;

impl MaintenanceCleanupPort for RootControlPlane {
    fn collect_checkpoint_orphans(
        &self,
        root: LibraryRootId,
    ) -> Result<SnapshotOrphanCollection, Error> {
        let _guard = self.prepare_write(root, false)?;
        super::super::durability::collect_orphan_checkpoints(
            &self.registry,
            &self.validation_cache,
            root,
            &mut |_, _| Ok(()),
        )
    }

    fn removal_inventory(&self, root: LibraryRootId) -> Result<RemovalInventory, Error> {
        self.prepare_read(root, false)?;
        let indexed_files = super::super::durability::indexed_file_map(&self.registry, root)?;
        let mut tombstones = Vec::new();
        for relative in migration::record_files(&self.registry, root, RecordKind::Tombstone)? {
            let Some(raw) =
                migration::read(&self.registry, root, &relative, migration::MAX_RECORD_BYTES)?
            else {
                continue;
            };
            let document: PortableRecordDocument = serde_json::from_str(&raw).map_err(|error| {
                Error::unavailable_with_source(
                    "removal inventory",
                    "cannot decode tombstone document",
                    error,
                )
            })?;
            let PortableRecord::Tombstone(tombstone) = document.record() else {
                continue;
            };
            if tombstone.deleted_kind == RecordKind::Tombstone {
                continue;
            }
            let typed = migration::original_relative(
                RecordKind::Tombstone,
                tombstone.object_uuid,
                Some(tombstone.deleted_kind),
            );
            if relative != typed {
                continue;
            }
            let digest = blake3::hash(raw.as_bytes()).to_hex().to_string();
            if indexed_files.get(&relative) != Some(&digest) {
                continue;
            }
            let target = migration::path(&self.registry, root, &relative)?;
            let modified = std::fs::metadata(&target)
                .map_err(|error| Error::io("inspect tombstone metadata", error, &target))?
                .modified()
                .map_err(|error| Error::io("inspect tombstone timestamp", error, &target))?;
            tombstones.push(TombstoneCandidate {
                document,
                expected_digest: digest.clone(),
                byte_length: u64::try_from(raw.len()).unwrap_or(u64::MAX),
                modified,
                indexed_digest: digest,
            });
        }
        Ok(RemovalInventory {
            indexed_files,
            tombstones,
        })
    }
}
