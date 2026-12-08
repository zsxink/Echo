//! Downloaded bytes become playable only after journaled publication of the
//! complete object resource set. Interrupted I/O keeps the journal retryable.

#![allow(clippy::missing_errors_doc)]

use std::io::Read;
use std::sync::Arc;

use crate::application::ports::{
    ContentHasher, LibraryFileSystem, RemoteResourceItem, RemoteResourceJournalPort,
    RemoteResourcePublication, RemoteResourceStage, RemoteResourceTarget, StagedResource,
};
use crate::domain::ids::{LibraryRootId, OperationId, RelativeMediaPath};
use crate::domain::sync::ObjectKey;
use crate::error::{Error, Subject};

mod locks;
mod maintenance;

#[cfg(test)]
mod tests;

/// Content already fully verified during one publication round.
///
/// A single `resume` decides whether to publish, publishes, re-checks the
/// result, confirms the whole set, then cleans staging — several decisions
/// about the same bytes. The round holds its object publication lock, so
/// remembering the digest each path was verified at removes the repeated full
/// reads without widening the window in which an external edit could go
/// unnoticed. Any write this module performs on a path invalidates it.
#[derive(Default)]
struct VerifiedFiles {
    entries: std::collections::HashMap<String, (u64, String)>,
}

impl VerifiedFiles {
    fn matches(&self, path: &RelativeMediaPath, length: u64, hash: &str) -> bool {
        self.entries
            .get(path.identity_key())
            .is_some_and(|(verified_length, verified_hash)| {
                *verified_length == length && verified_hash == hash
            })
    }

    fn record(&mut self, path: &RelativeMediaPath, length: u64, hash: &str) {
        self.entries
            .insert(path.identity_key().to_owned(), (length, hash.to_owned()));
    }

    fn invalidate(&mut self, path: &RelativeMediaPath) {
        self.entries.remove(path.identity_key());
    }
}

#[derive(Clone)]
pub struct RemoteResourcePublishDeps {
    pub fs: Arc<dyn LibraryFileSystem>,
    pub hasher: Arc<dyn ContentHasher>,
    pub journal: Arc<dyn RemoteResourceJournalPort>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemotePublicationOutcome {
    pub media_ready: bool,
    pub remaining_resources: usize,
}

pub type RemoteRecoveryResults = Vec<(OperationId, Result<RemotePublicationOutcome, Error>)>;

pub struct PublishRemoteResources {
    deps: RemoteResourcePublishDeps,
}

impl PublishRemoteResources {
    #[must_use]
    pub const fn new(deps: RemoteResourcePublishDeps) -> Self {
        Self { deps }
    }

    pub fn prepare(
        &self,
        root: LibraryRootId,
        operation: OperationId,
        object: ObjectKey,
        resources: Vec<RemoteResourceTarget>,
    ) -> Result<(), Error> {
        let lock = locks::for_object(root, object)?;
        let _guard = locks::acquire(&lock)?;
        if resources.is_empty() || resources.len() > 32 {
            return Err(Error::validation(
                Subject::Other,
                "resources",
                "expected 1..=32 resources",
            ));
        }
        let group =
            blake3::hash(
                &serde_json::to_vec(&resources).map_err(|source| Error::Storage {
                    what: "resource declaration encoding".to_owned(),
                    source: Box::new(source),
                })?,
            )
            .to_hex();
        let (kind, id) = object_local_key(object);
        let mut paths = std::collections::HashSet::new();
        let mut verified = VerifiedFiles::default();
        let items = resources
            .into_iter()
            .enumerate()
            .map(|(index, target)| {
                let path = RelativeMediaPath::new(target.manifest.relative_path.as_str())?;
                if !paths.insert(path.identity_key().to_owned()) {
                    return Err(Error::conflict("duplicate normalized resource destination"));
                }
                let staging_path = format!(
                    "{}/{}/{index}",
                    crate::domain::library::STAGING_ROOT,
                    operation.as_uuid().simple()
                );
                // Retain the logical audio/lyrics path on first download, or
                // adopt it when it already contains this exact version after
                // a local tag edit. This keeps a rescan from importing the
                // same edited file as a second song. Conflicting content stays
                // in an isolated Echo version path.
                let local_path = if matches!(object, ObjectKey::Song(_))
                    && matches!(
                        target.manifest.kind,
                        crate::domain::sync::SharedResourceKind::Audio
                            | crate::domain::sync::SharedResourceKind::LyricsSidecar
                    )
                    && ((target.expected_old_digest.is_none()
                        && !self.deps.fs.path_exists(root, &path)?)
                        || self.matches(
                            &mut verified,
                            root,
                            &path,
                            &target.manifest.digest.to_hex(),
                            target.manifest.length,
                        )?) {
                    path.normalized().to_owned()
                } else {
                    format!("echo/media/{kind}/{id}/{group}/{}", path.normalized())
                };
                RelativeMediaPath::new(&local_path)?;
                Ok(RemoteResourceItem {
                    target,
                    stage: RemoteResourceStage::Planned,
                    staging_path,
                    local_path,
                    old_path: None,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        self.deps.journal.prepare(&RemoteResourcePublication {
            root,
            operation,
            object,
            items,
            completed: false,
        })
    }

    /// Stream private blob content through the constrained library staging
    /// adapter. Full length and BLAKE3 are independently checked by Core.
    pub fn stage(
        &self,
        root: LibraryRootId,
        operation: OperationId,
        index: usize,
        content: &mut dyn Read,
    ) -> Result<(), Error> {
        let object = self.publication_object(root, operation)?;
        let lock = locks::for_object(root, object)?;
        let _guard = locks::acquire(&lock)?;
        let mut publication = self.reload_publication(root, operation, object)?;
        let item = publication
            .items
            .get_mut(index)
            .ok_or_else(|| Error::validation(Subject::Other, "resource index", "out of bounds"))?;
        if item.stage != RemoteResourceStage::Planned {
            return Ok(());
        }
        let staged = StagedResource::new(operation, index.to_string())?;
        let copy = self.deps.fs.stage_stream(root, &staged, content)?;
        if copy.staged_path.normalized() != item.staging_path
            || copy.size != item.target.manifest.length
            || copy.blake3 != item.target.manifest.digest.to_hex()
        {
            self.deps.fs.discard_staged(root, &staged)?;
            return Err(Error::conflict(
                "downloaded resource failed full length or BLAKE3 validation",
            ));
        }
        item.stage = RemoteResourceStage::Validated;
        self.deps.journal.save(&publication)
    }

    /// Resume after a restart or file-in-use failure. Old versions stay in
    /// immutable version locations and are never automatically deleted.
    pub fn resume(
        &self,
        root: LibraryRootId,
        operation: OperationId,
    ) -> Result<RemotePublicationOutcome, Error> {
        let object = self.publication_object(root, operation)?;
        let lock = locks::for_object(root, object)?;
        let _guard = locks::acquire(&lock)?;
        let mut publication = self.reload_publication(root, operation, object)?;
        let mut verified = VerifiedFiles::default();
        if publication.completed {
            self.verify_completed(&publication, &mut verified)?;
            self.cleanup_completed_staging(&publication, &mut verified);
            return Ok(RemotePublicationOutcome {
                media_ready: true,
                remaining_resources: 0,
            });
        }
        let remaining_resources = self.publish_pending_items(&mut publication, &mut verified)?;
        if remaining_resources == 0 {
            self.verify_final_set(&publication, &mut verified)?;
            self.deps.journal.finish(&publication)?;
            self.cleanup_completed_staging(&publication, &mut verified);
        }
        Ok(RemotePublicationOutcome {
            media_ready: remaining_resources == 0,
            remaining_resources,
        })
    }

    /// Resume a bounded publication batch. Every publication keeps its own
    /// directory commit and journal; only the completed associations are
    /// persisted in one transaction. One object's hard failure does not hide
    /// progress for the others, exactly like [`Self::resume`] per object.
    pub fn resume_batch(
        &self,
        root: LibraryRootId,
        operations: &[OperationId],
    ) -> Result<RemoteRecoveryResults, Error> {
        // Read only enough identity to select locks, then reload every journal
        // under those locks. Stable ordering prevents reversed batches deadlocking.
        let identities: Vec<_> = operations
            .iter()
            .map(|operation| self.publication_object(root, *operation))
            .collect();
        let mut objects: Vec<_> = identities
            .iter()
            .filter_map(|object| object.as_ref().ok().copied())
            .collect();
        objects.sort_by_cached_key(|object| object_local_key(*object));
        objects.dedup();
        let locks: Vec<_> = objects
            .into_iter()
            .map(|object| locks::for_object(root, object))
            .collect::<Result<_, _>>()?;
        let _guards: Vec<_> = locks.iter().map(locks::acquire).collect::<Result<_, _>>()?;
        let mut verified = VerifiedFiles::default();
        let mut outcomes: Vec<Option<Result<RemotePublicationOutcome, Error>>> =
            operations.iter().map(|_| None).collect();
        let mut ready: Vec<(usize, RemoteResourcePublication)> = Vec::new();
        for (position, (operation, identity)) in
            operations.iter().copied().zip(identities).enumerate()
        {
            let loaded =
                identity.and_then(|object| self.reload_publication(root, operation, object));
            let mut publication = match loaded {
                Ok(publication) => publication,
                Err(error) => {
                    outcomes[position] = Some(Err(error));
                    continue;
                }
            };
            if publication.completed {
                let result = self
                    .verify_completed(&publication, &mut verified)
                    .map(|()| {
                        self.cleanup_completed_staging(&publication, &mut verified);
                        RemotePublicationOutcome {
                            media_ready: true,
                            remaining_resources: 0,
                        }
                    });
                outcomes[position] = Some(result);
                continue;
            }
            let remaining_resources =
                match self.publish_pending_items(&mut publication, &mut verified) {
                    Ok(remaining) => remaining,
                    Err(error) => {
                        outcomes[position] = Some(Err(error));
                        continue;
                    }
                };
            if remaining_resources > 0 {
                outcomes[position] = Some(Ok(RemotePublicationOutcome {
                    media_ready: false,
                    remaining_resources,
                }));
                continue;
            }
            if let Err(error) = self.verify_final_set(&publication, &mut verified) {
                outcomes[position] = Some(Err(error));
                continue;
            }
            ready.push((position, publication));
        }
        if !ready.is_empty() {
            let publications: Vec<_> = ready
                .iter()
                .map(|(_, publication)| publication.clone())
                .collect();
            let finished = self.deps.journal.finish_batch(&publications)?;
            for ((position, publication), result) in ready.into_iter().zip(finished) {
                outcomes[position] = Some(result.map(|()| {
                    self.cleanup_completed_staging(&publication, &mut verified);
                    RemotePublicationOutcome {
                        media_ready: true,
                        remaining_resources: 0,
                    }
                }));
            }
        }
        operations
            .iter()
            .copied()
            .zip(outcomes)
            .map(|(operation, outcome)| {
                let outcome = outcome.ok_or_else(|| {
                    Error::invariant("batch publication recorded no outcome for an operation")
                })?;
                Ok((operation, outcome))
            })
            .collect()
    }

    /// Journal identity is immutable, but adapter results are checked again after
    /// waiting so a replaced intent cannot cause writes under the wrong lock.
    fn publication_object(
        &self,
        root: LibraryRootId,
        operation: OperationId,
    ) -> Result<ObjectKey, Error> {
        let publication = self.deps.journal.load(root, operation)?;
        if publication.root != root || publication.operation != operation {
            return Err(Error::conflict("resource publication identity changed"));
        }
        Ok(publication.object)
    }

    fn reload_publication(
        &self,
        root: LibraryRootId,
        operation: OperationId,
        object: ObjectKey,
    ) -> Result<RemoteResourcePublication, Error> {
        let publication = self.deps.journal.load(root, operation)?;
        if publication.root != root
            || publication.operation != operation
            || publication.object != object
        {
            return Err(Error::conflict("resource publication identity changed"));
        }
        Ok(publication)
    }

    /// A completed association must still point at the declared bytes.
    fn verify_completed(
        &self,
        publication: &RemoteResourcePublication,
        verified: &mut VerifiedFiles,
    ) -> Result<(), Error> {
        for item in &publication.items {
            if !self.matches(
                verified,
                publication.root,
                &RelativeMediaPath::new(&item.local_path)?,
                &item.target.manifest.digest.to_hex(),
                item.target.manifest.length,
            )? {
                return Err(Error::conflict(
                    "completed local resource changed externally",
                ));
            }
        }
        Ok(())
    }

    /// Publish every item that has verified staging bytes. Returns how many
    /// items remain unpublished.
    fn publish_pending_items(
        &self,
        publication: &mut RemoteResourcePublication,
        verified: &mut VerifiedFiles,
    ) -> Result<usize, Error> {
        for index in 0..publication.items.len() {
            if let Err(error) = self.publish_item(publication, index, verified) {
                if !self.deps.fs.is_publication_blocked(&error) {
                    return Err(error);
                }
                // The validated staging path and previous association are
                // durable. Keep this item pending and allow other items to
                // progress without pretending this object is media-ready.
            }
        }
        Ok(publication
            .items
            .iter()
            .filter(|item| item.stage != RemoteResourceStage::Published)
            .count())
    }

    /// Confirm the whole set still holds the declared bytes before the
    /// association becomes atomic.
    fn verify_final_set(
        &self,
        publication: &RemoteResourcePublication,
        verified: &mut VerifiedFiles,
    ) -> Result<(), Error> {
        let root = publication.root;
        for item in &publication.items {
            let resource = &item.target.manifest;
            if !self.matches(
                verified,
                root,
                &RelativeMediaPath::new(&item.local_path)?,
                &resource.digest.to_hex(),
                resource.length,
            )? {
                return Err(Error::conflict(
                    "resource version changed before atomic association",
                ));
            }
            if let (Some(previous), Some(expected)) =
                (&item.old_path, item.target.expected_old_digest)
            {
                let previous = RelativeMediaPath::new(previous)?;
                if self.deps.hasher.hash(root, &previous)? != expected.to_hex()
                    // A local tag edit can already have transformed the
                    // previous file into exactly this declared version.
                    // Accept only full verified target content; arbitrary
                    // external changes still keep the association blocked.
                    && !self.matches(
                        verified,
                        root,
                        &previous,
                        &resource.digest.to_hex(),
                        resource.length,
                    )?
                {
                    return Err(Error::conflict(
                        "previous local resource changed externally",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Each result is independent: one occupied or externally changed file
    /// cannot hide recovery progress for another operation.
    pub fn recover(&self, root: LibraryRootId) -> Result<RemoteRecoveryResults, Error> {
        Ok(self
            .deps
            .journal
            .incomplete(root)?
            .into_iter()
            .map(|operation| (operation, self.resume(root, operation)))
            .collect())
    }

    fn cleanup_completed_staging(
        &self,
        publication: &RemoteResourcePublication,
        verified: &mut VerifiedFiles,
    ) {
        // A completed association proves another verified copy exists. Only
        // remove an exact redundant copy named by that journal: unknown
        // operations, conflicting bytes and controlled trash remain intact.
        for item in &publication.items {
            let result = (|| {
                let staging = RelativeMediaPath::new(&item.staging_path)?;
                if self.matches(
                    verified,
                    publication.root,
                    &staging,
                    &item.target.manifest.digest.to_hex(),
                    item.target.manifest.length,
                )? {
                    self.deps
                        .fs
                        .discard_staging_path(publication.root, &staging)?;
                    verified.invalidate(&staging);
                }
                Ok::<_, Error>(())
            })();
            if let Err(error) = result {
                // Cleanup is retryable on a later completed resume; it must
                // not turn an available, atomically associated set into an
                // apparent failed publication.
                tracing::warn!(
                    error_code = error.code(),
                    "completed resource staging cleanup deferred"
                );
            }
        }
    }

    fn publish_item(
        &self,
        publication: &mut RemoteResourcePublication,
        index: usize,
        verified: &mut VerifiedFiles,
    ) -> Result<(), Error> {
        let root = publication.root;
        let item = &publication.items[index];
        let target = RelativeMediaPath::new(&item.local_path)?;
        let staging = RelativeMediaPath::new(&item.staging_path)?;
        let expected = item.target.manifest.digest.to_hex();
        if self.matches(
            verified,
            root,
            &target,
            &expected,
            item.target.manifest.length,
        )? {
            publication.items[index].stage = RemoteResourceStage::Published;
            self.deps.journal.save(publication)?;
            return Ok(());
        }
        if item.stage == RemoteResourceStage::Published {
            return Err(Error::conflict("published resource changed externally"));
        }
        // A crash after staging but before the state write can be recovered
        // from the durable planned path, without accepting a partial file.
        // A Planned item without a matching staging file means the transfer
        // has not started yet or was interrupted before staging completed;
        // this is a normal transient state and the caller (host-side transfer)
        // will re-send the bytes. Log at debug so it is observable without noise.
        if !self.matches(
            verified,
            root,
            &staging,
            &expected,
            item.target.manifest.length,
        )? {
            if item.stage == RemoteResourceStage::Planned {
                tracing::debug!(
                    operation = %publication.operation,
                    index,
                    "resource item is planned but staging file is absent or incomplete; \
                     waiting for transfer to deliver bytes",
                );
            }
            return Ok(());
        }
        if self.deps.fs.path_exists(root, &target)? {
            return Err(Error::conflict(
                "immutable resource version contains foreign content",
            ));
        }
        let staged = StagedResource::new(publication.operation, index.to_string())?;
        match self.deps.fs.publish(root, &staged, &target) {
            Err(Error::Permission {
                kind: crate::error::PermKind::NotOwner,
                ..
            }) => {
                self.deps
                    .fs
                    .publish_from_staging_path(root, &staging, &target)?;
            }
            result => result?,
        }
        // The target now holds bytes this module just wrote; a cached result
        // for an earlier version at that path no longer applies.
        verified.invalidate(&target);
        if !self.matches(
            verified,
            root,
            &target,
            &expected,
            publication.items[index].target.manifest.length,
        )? {
            return Err(Error::conflict(
                "published resource failed full verification",
            ));
        }
        publication.items[index].stage = RemoteResourceStage::Published;
        self.deps.journal.save(publication)
    }

    fn matches(
        &self,
        verified: &mut VerifiedFiles,
        root: LibraryRootId,
        path: &RelativeMediaPath,
        hash: &str,
        length: u64,
    ) -> Result<bool, Error> {
        if !self.deps.fs.path_exists(root, path)? {
            verified.invalidate(path);
            return Ok(false);
        }
        if verified.matches(path, length, hash) {
            return Ok(true);
        }
        let size = self.deps.fs.file_meta(root, path)?.size;
        if size != length {
            verified.invalidate(path);
            return Ok(false);
        }
        if self.deps.hasher.hash(root, path)? != hash {
            verified.invalidate(path);
            return Ok(false);
        }
        verified.record(path, length, hash);
        Ok(true)
    }
}

fn object_local_key(object: ObjectKey) -> (&'static str, String) {
    match object {
        ObjectKey::Song(id) => ("song", id.to_string()),
        ObjectKey::Playlist(id) => ("playlist", id.to_string()),
        ObjectKey::PlaylistItem(id) => ("playlist-item", id.to_string()),
        ObjectKey::LibraryRoot(id) => ("library-root", id.to_string()),
        ObjectKey::Favorite(id) => ("favorite", id.to_string()),
        ObjectKey::Override(id) => ("override", id.to_string()),
        ObjectKey::PlayStats(id) => ("play-stats", id.to_string()),
    }
}
