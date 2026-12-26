//! Only the reviewed artist operation may be rebased. Keep images used by
//! another pending parent, and never remove a dependency of a frozen request.
use super::{Intent, ObjectKey, ProtocolError, Record, Result, WriterState};
use crate::domain::object_store::{Cover, ResourceKind};
use std::collections::BTreeSet;
use uuid::Uuid;

impl WriterState {
    pub(crate) fn choose_artist(&mut self, remote: &Record, keep: Option<Uuid>) -> Result<()> {
        if self.frozen.is_some() || !matches!(remote, Record::ArtistCover { .. }) {
            return Err(ProtocolError::Transition);
        }
        let key = ObjectKey::of(remote);
        let index = self
            .pending
            .iter()
            .position(|op| op.key() == key)
            .ok_or(ProtocolError::Identity)?;
        let edit = self.pending.remove(index);
        if let Some(operation_id) = keep {
            self.queue(Intent {
                operation_id,
                base: Some(remote.clone()),
                local: edit.local,
            })?;
        }
        Ok(())
    }

    pub(crate) fn release_artist_images(&mut self, previous: &Self) {
        let mut unused: BTreeSet<_> = previous
            .pending
            .iter()
            .filter_map(|op| match op.local {
                Record::ArtistCover {
                    cover: Cover::Set { image },
                    ..
                } => Some(ObjectKey::resource(image)),
                _ => None,
            })
            .collect();
        for op in self
            .pending
            .iter()
            .chain(self.frozen.iter().flat_map(|b| &b.operations))
        {
            for key in op.local.references() {
                unused.remove(&key);
            }
        }
        self.pending.retain(|op| !unused.contains(&op.key()) ||
            !matches!(&op.local, Record::Resource { resource } if resource.kind == ResourceKind::Image));
    }
}
