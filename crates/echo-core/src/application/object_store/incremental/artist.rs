//! Artist preferences are local directory state. Their only shared data is
//! the scoped, normalized key and either an image digest or an explicit clear.
use super::{batch, Error, Incoming, Incremental, Journal, ObjectKey, Result};
use crate::application::artwork;
use crate::application::ports::object_store::{StoreError, VersionStore};
use crate::domain::library::durability::{
    ArtistCoverState, DurableResource, LibraryBatch, StateKind,
};
use crate::domain::library::PortableAssetReference;
use crate::domain::object_store::identity::Direction;
use crate::domain::object_store::journal::Recovery;
use crate::domain::object_store::merge::{merge_record, Conflict};
use crate::domain::object_store::writer::Intent;
use crate::domain::object_store::{Cover, Digest, ProtocolError, Record, Resource, ResourceKind};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtistChoice {
    Local,
    Remote,
}

fn image_asset(resource: &Resource) -> Result<PortableAssetReference> {
    if resource.kind != ResourceKind::Image {
        return Err(ProtocolError::Reference.into());
    }
    Ok(PortableAssetReference {
        content_hash: resource.digest.to_string(),
        byte_len: resource.byte_len,
        mime: resource.mime.clone(),
    })
}

fn verify_original(journal: &Journal<'_>, asset: &PortableAssetReference) -> Result<()> {
    let image = asset.content_hash.parse()?;
    let repair = || Error::ArtistRepair {
        library_id: journal.scope.shared,
        image,
    };
    let bytes = journal
        .control
        .durability()
        .ok_or(Error::Pending)?
        .read_asset(journal.root, &asset.content_hash)
        .map_err(|_| repair())?
        .ok_or_else(repair)?;
    if bytes.len() as u64 != asset.byte_len
        || Digest::of(&bytes) != image
        || artwork::validate(&bytes, &asset.mime).is_err()
    {
        return Err(repair());
    }
    Ok(())
}

impl Incremental {
    pub(super) fn admit_artists(
        &self,
        journal: &Journal<'_>,
        next: &mut Recovery,
        repairs: &mut BTreeSet<Digest>,
    ) -> Result<usize> {
        let mut verified = BTreeMap::new();
        for (&key, edit) in &self.state.artist_edits {
            let local = self.identities.translate(
                Direction::Outbound,
                &edit.record(edit.artwork.library_id.as_uuid())?,
            )?;
            let operation_id = Uuid::new_v5(&edit.operation, edit.artwork.id().as_bytes());
            if let Some(asset) = &edit.artwork.asset {
                let image = asset.content_hash.parse()?;
                if let Some(previous) = verified.insert(image, asset) {
                    if previous != asset {
                        return Err(ProtocolError::Reference.into());
                    }
                } else {
                    match verify_original(journal, asset) {
                        Ok(()) => self.queue_image(next, image, asset, operation_id)?,
                        Err(Error::ArtistRepair { .. }) => {
                            repairs.insert(image);
                        }
                        Err(error) => return Err(error),
                    }
                }
                if repairs.contains(&image) {
                    // Leave every reference to this image in the directory,
                    // without holding up unrelated local edits.
                    continue;
                }
            }
            next.writer.queue(Intent {
                operation_id,
                base: self.confirmed(ObjectKey::of(&local)).cloned(),
                local,
            })?;
            next.artist_edits.remove(&key);
        }
        let admitted = self.state.artist_edits.len() - next.artist_edits.len();
        if admitted > 0 {
            next.writer.release_artist_images(&self.state.writer);
        }
        Ok(admitted)
    }

    fn queue_image(
        &self,
        next: &mut Recovery,
        image: Digest,
        asset: &PortableAssetReference,
        operation: Uuid,
    ) -> Result<()> {
        let key = ObjectKey::resource(image);
        if let Some(Record::Resource { resource }) = self.catalog.get(key).or_else(|| {
            next.writer
                .pending()
                .iter()
                .find(|op| op.key() == key)
                .map(|op| &op.local)
        }) {
            if &image_asset(resource)? != asset {
                return Err(ProtocolError::Reference.into());
            }
            return Ok(());
        }
        next.writer.queue(Intent {
            operation_id: Uuid::new_v5(&operation, b"image"),
            base: None,
            local: Record::Resource {
                resource: Resource {
                    digest: image,
                    byte_len: asset.byte_len,
                    resource_space_id: self.catalog.snapshot().head.resource_space_id,
                    kind: ResourceKind::Image,
                    mime: asset.mime.clone(),
                    songs: vec![],
                },
            },
        })?;
        Ok(())
    }

    fn artist_asset(&self, image: Digest) -> Result<PortableAssetReference> {
        let key = ObjectKey::resource(image);
        let record = self.catalog.get(key).or_else(|| {
            self.state
                .writer
                .pending()
                .iter()
                .find(|op| op.key() == key)
                .map(|op| &op.local)
        });
        let Some(Record::Resource { resource }) = record else {
            return Err(ProtocolError::Reference.into());
        };
        image_asset(resource)
    }

    // A caller can supply prepared artwork or leave it to the receiver. Never
    // allow a different selection to piggyback on another page's receipt.
    pub(super) fn prepare_artists(
        &self,
        journal: &Journal<'_>,
        incoming: &Incoming,
        receipt: &mut LibraryBatch,
    ) -> Result<()> {
        let mut provided = BTreeMap::new();
        for change in receipt
            .state
            .iter()
            .filter(|s| s.kind == StateKind::ArtistCover)
        {
            if provided
                .insert(change.id, ArtistCoverState::from_change(change)?)
                .is_some()
            {
                return Err(Error::Pending);
            }
        }
        let mut checked = BTreeSet::new();
        for record in &incoming.records {
            let Record::ArtistCover {
                artist_key, cover, ..
            } = record
            else {
                continue;
            };
            self.identities.translate(Direction::Inbound, record)?;
            let asset = match *cover {
                Cover::Clear {} => None,
                Cover::Set { image } => {
                    let asset = self.artist_asset(image)?;
                    if checked.insert(image) {
                        verify_original(journal, &asset)?;
                        let resource = DurableResource {
                            relative_path: format!("echo/assets/{}", asset.content_hash),
                            content_hash: asset.content_hash.clone(),
                            byte_length: asset.byte_len,
                        };
                        if !receipt.resources.contains(&resource) {
                            receipt.resources.push(resource);
                        }
                    }
                    Some(asset)
                }
            };
            let expected =
                ArtistCoverState::new(self.state.scope.local, artist_key.clone(), asset)?;
            if let Some(actual) = provided.remove(&expected.id()) {
                if actual != expected {
                    return Err(Error::Pending);
                }
            } else {
                receipt.state.push(expected.into_change()?);
            }
        }
        if !provided.is_empty() {
            return Err(Error::Pending);
        }
        Ok(())
    }

    /// Resolve only the displayed conflict. The normal receiver still verifies
    /// and commits the selected original together with the incoming range.
    ///
    /// # Errors
    /// Changed evidence or a newer directory or remote head requires a new review.
    pub fn resolve_artist_cover(
        &mut self,
        journal: &Journal<'_>,
        store: &dyn VersionStore,
        reviewed: &Conflict,
        choice: ArtistChoice,
    ) -> Result<()> {
        self.verify(journal)?;
        let Some(remote @ Record::ArtistCover { .. }) = &reviewed.remote else {
            return Err(Error::Pending);
        };
        let key = ObjectKey::of(remote);
        let op = self
            .state
            .writer
            .pending()
            .iter()
            .find(|op| op.key() == key)
            .ok_or(Error::Pending)?;
        if self.has_candidate(remote)
            || self.catalog.get(key) != Some(remote)
            || merge_record(op.base.as_ref(), Some(&op.local), Some(remote))?
                .conflict
                .as_deref()
                != Some(reviewed)
        {
            return Err(Error::Pending);
        }
        if store.head(Some(&self.catalog.snapshot().token))?.is_some() {
            return Err(StoreError::Changed.into());
        }
        let mut next = self.state.clone();
        let receipt = batch(&next);
        next.writer.choose_artist(
            remote,
            (choice == ArtistChoice::Local).then_some(receipt.operation_id),
        )?;
        next.writer.release_artist_images(&self.state.writer);
        self.save(journal, next, receipt)
    }
}
