//! Reclaim only staging named by a completed, root-scoped publication journal.

use std::collections::BTreeMap;

use crate::application::ports::{CompletedRemotePublicationReader, RemoteResourcePublication};

use super::{locks, Error, LibraryRootId, OperationId, PublishRemoteResources, RelativeMediaPath};

impl PublishRemoteResources {
    /// Clean one completed publication without scanning unknown staging paths.
    ///
    /// # Errors
    /// Rejects incomplete journals or unsafe staging paths. Media bytes are
    /// never removed; the filesystem only attempts atomic empty-dir removal.
    pub fn cleanup_completed(
        &self,
        root: LibraryRootId,
        operation: OperationId,
        reader: &dyn CompletedRemotePublicationReader,
    ) -> Result<(), Error> {
        let publication = reader.load_completed(root, operation)?;
        validate_identity(&publication, root, operation)?;
        let object = publication.object;
        let lock = locks::for_object(root, object)?;
        let _guard = locks::acquire(&lock)?;
        let publication = reader.load_completed(root, operation)?;
        validate_identity(&publication, root, operation)?;
        if publication.object != object {
            return Err(Error::conflict("staging cleanup object changed"));
        }
        let mut parents = BTreeMap::new();
        for item in &publication.items {
            let staging = RelativeMediaPath::new(&item.staging_path)?;
            let parent = staging
                .normalized()
                .rsplit_once('/')
                .map(|(parent, _)| parent)
                .filter(|parent| {
                    parent
                        .strip_prefix("echo/tmp/")
                        .is_some_and(|id| id.parse::<OperationId>().is_ok_and(|id| id == operation))
                })
                .ok_or_else(|| {
                    Error::conflict("staging directory does not belong to the publication")
                })?;
            parents.entry(parent.to_owned()).or_insert(staging);
        }
        for path in parents.values() {
            self.deps.fs.prune_staging_parent(root, path)?;
        }
        Ok(())
    }
}

fn validate_identity(
    publication: &RemoteResourcePublication,
    root: LibraryRootId,
    operation: OperationId,
) -> Result<(), Error> {
    if publication.root != root || publication.operation != operation || !publication.completed {
        return Err(Error::conflict(
            "staging cleanup requires the original completed publication",
        ));
    }
    Ok(())
}
