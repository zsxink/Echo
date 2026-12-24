//! A deletion is a conditional decision about a graph, never a collection of
//! independently sendable tombstones. No physical object is deleted here.
use super::{outgoing, Error, Incoming, Incremental, Result};
use crate::application::object_store::{
    publication::Publisher, recovery::Journal, Change, ObjectKey,
};
use crate::application::ports::object_store::StoreError;
use crate::domain::library::durability::{LibraryBatch, StateKind};
use crate::domain::library::{PortableRecord, RecordKind};
use crate::domain::object_store::identity::{IdentityMap, Status};
use crate::domain::object_store::journal::{
    deletion::{affected, related, same_records},
    LocalKey, Recovery,
};
use crate::domain::object_store::writer::Intent;
use crate::domain::object_store::{Kind, Outcome, ProtocolError, Record};
use crate::domain::sync::{DeleteIntentState, LocalDeleteIntent};
use crate::error::Error as LocalError;
use std::collections::BTreeSet;
use uuid::Uuid;

/// The caller must display the current group before explicitly overriding a
/// changed baseline. Reusing a decision with another group fails closed.
#[derive(Clone, Debug, Eq)]
pub struct DeletionReview {
    key: LocalKey,
    source: Uuid,
    pub observed: Vec<Record>,
    pub current: Vec<Record>,
}

impl PartialEq for DeletionReview {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.source == other.source
            && same_records(&self.observed, &other.observed)
            && same_records(&self.current, &other.current)
    }
}

impl DeletionReview {
    #[must_use]
    pub fn changed(&self) -> bool {
        !same_records(&self.observed, &self.current)
    }
}

impl Incremental {
    /// # Errors
    /// Requires an actual terminal directory receipt and a live shared target.
    pub fn review_deletion(&self, journal: &Journal<'_>, key: LocalKey) -> Result<DeletionReview> {
        self.verify(journal)?;
        let d = self.state.deletions.get(&key).ok_or(Error::Pending)?;
        let source = *self.state.candidates.get(&key).ok_or(Error::Pending)?;
        if d.state != DeleteIntentState::Finalized || self.state.writer.frozen().is_some() {
            return Err(Error::Pending);
        }
        let (row, receipt) = journal.candidate_receipt(key, source)?;
        if !matches!(row, PortableRecord::Tombstone(_))
            || receipt.origin != crate::domain::library::durability::ChangeOrigin::LocalEdit
        {
            return Err(Error::Pending);
        }
        if key.kind == RecordKind::Song {
            let mapping = self.identities.by_local(key.id).ok_or(Error::Pending)?;
            let terminal = receipt.state.iter().any(|s| {
                if s.kind != StateKind::DeleteIntent || s.id != d.intent {return false;}
                let Ok(intent) = serde_json::from_value::<LocalDeleteIntent>(s.payload.clone()) else {return false;};
                intent.state == DeleteIntentState::Finalized &&
                    matches!(intent.object,crate::domain::sync::ObjectKey::Song(song) if song.as_uuid()==key.id)
            });
            if mapping.status != Status::Confirmed || mapping.shared != d.shared || !terminal {
                return Err(Error::Pending);
            }
        } else if source != d.intent {
            return Err(Error::Pending);
        }
        let target = d.target(key);
        if self.catalog.get(target).is_none() {
            return Err(Error::Pending);
        }
        Ok(DeletionReview {
            key,
            source,
            observed: d.observed.clone(),
            current: if key.kind == RecordKind::PlaylistItem {
                // Never broaden an observed removal to a later re-addition.
                d.observed
                    .iter()
                    .filter_map(|r| self.catalog.get(ObjectKey::of(r)).cloned())
                    .collect()
            } else {
                affected(target, &self.catalog.graph.records)
            },
        })
    }

    /// With no explicit approval only an unchanged group may be published.
    /// # Errors
    /// Reports new dependencies, unprocessed inbound ranges, competing edits
    /// and uncertain commits. Reopen and reconcile before retrying.
    pub fn publish_deletion(
        mut self,
        journal: &Journal<'_>,
        publisher: &Publisher<'_>,
        key: LocalKey,
        approval: Option<&DeletionReview>,
    ) -> Result<Self> {
        publisher.owner(&self.state.writer)?;
        let review = self.review_deletion(journal, key)?;
        if approval.is_some_and(|a| a != &review) || (review.changed() && approval.is_none()) {
            return Err(Error::DeletionChanged(Box::new(review)));
        }
        if !self.groups.is_empty() || review.current.iter().any(|r| self.held_by_copy(r)) {
            return Err(Error::Pending);
        }
        let d = &self.state.deletions[&key];
        let target = d.target(key);
        if self
            .state
            .writer
            .pending()
            .iter()
            .any(|op| related(target, &op.local))
        {
            return Err(Error::Pending);
        }
        if publisher
            .store
            .head(Some(&self.catalog.snapshot().token))?
            .is_some()
        {
            return Err(StoreError::Changed.into());
        }
        let version = self
            .catalog
            .snapshot()
            .head
            .version
            .checked_add(1)
            .ok_or(ProtocolError::Capacity)?;
        let marker = Record::Tombstone {
            target: target.kind,
            object_id: d.shared,
            writer_id: publisher.writer_id,
            deleted_version: version,
        };
        let operation = Intent {
            operation_id: Uuid::new_v5(
                &review.source,
                &serde_json::to_vec(&review.current).map_err(|_| ProtocolError::Encoding)?,
            ),
            base: None,
            local: marker,
        };
        let changes = self.cascade(&review, version)?;
        let mut writer = self.state.writer.clone();
        let prepared = publisher.freeze_deletion(
            &self.catalog,
            &mut writer,
            operation,
            review.source,
            changes,
            |w| outgoing::save_writer(journal, &mut self.directory, &mut self.state, w),
        )?;
        prepared.publish(&mut self.catalog, publisher.store)?;
        Self::open(journal, publisher.store)
    }

    fn cascade(&self, review: &DeletionReview, version: u64) -> Result<Vec<Change>> {
        let removed: BTreeSet<_> = review
            .current
            .iter()
            .filter(|r| r.kind() != Kind::Resource)
            .map(ObjectKey::of)
            .collect();
        let mut changes = Vec::new();
        for r in &review.current {
            let key = ObjectKey::of(r);
            let id = match r {
                Record::Song { song_id, .. }
                | Record::Favorite { song_id, .. }
                | Record::Statistics { song_id, .. }
                | Record::Overlay { song_id, .. } => *song_id,
                Record::Playlist { playlist_id, .. } => *playlist_id,
                Record::Member { member_id, .. } => *member_id,
                Record::Resource { resource } => {
                    if self.catalog.graph.referenced_outside(key, &removed) {
                        let mut next = resource.clone();
                        next.songs
                            .retain(|id| !removed.contains(&ObjectKey::uuid(Kind::Song, *id)));
                        if next != *resource {
                            changes.push(Record::Resource { resource: next }.into());
                        }
                    } else {
                        changes.push(Change::Remove(key));
                    }
                    continue;
                }
                _ => return Err(ProtocolError::Reference.into()),
            };
            changes.push(Change::Remove(key));
            changes.push(
                Record::Tombstone {
                    target: key.kind,
                    object_id: id,
                    writer_id: self.state.scope.writer,
                    deleted_version: version,
                }
                .into(),
            );
        }
        Ok(changes)
    }

    /// Withdraw a local final deletion, atomically restoring shared relations
    /// through the normal receiver. Media verification belongs to that receiver.
    /// # Errors
    /// Rejects a stale decision or incomplete receiver after-images.
    pub fn keep_remote(
        &mut self,
        journal: &Journal<'_>,
        publisher: &Publisher<'_>,
        review: &DeletionReview,
        prepare: impl FnOnce(
            &Incoming,
            &IdentityMap,
        ) -> std::result::Result<Option<LibraryBatch>, LocalError>,
    ) -> Result<()> {
        if self.review_deletion(journal, review.key)? != *review || !self.groups.is_empty() {
            return Err(Error::Pending);
        }
        let mut incoming = Incoming {
            kind: self.state.deletions[&review.key].target(review.key).kind,
            records: review.current.clone(),
            originals: BTreeSet::new(),
        };
        incoming
            .originals
            .extend(review.current.iter().filter_map(|r| match r {
                Record::Resource { resource } => Some(resource.digest),
                _ => None,
            }));
        let mut receipt = prepare(&incoming, &self.identities)?.ok_or(Error::Pending)?;
        incoming.verify(&self.identities, &receipt)?;
        if publisher
            .store
            .head(Some(&self.catalog.snapshot().token))?
            .is_some()
        {
            return Err(StoreError::Changed.into());
        }
        let mut next = self.state.clone();
        self.arrange_playlists(&mut next, &mut receipt)?;
        clear(&mut next, review.key, review.source);
        self.save(journal, next, receipt)
    }

    pub(super) fn defer(
        &self,
        next: &mut Recovery,
        groups: &std::collections::VecDeque<(Kind, super::work::Work)>,
    ) {
        for (&key, d) in &mut next.deletions {
            let target = d.target(key);
            // A member tombstone only names the member. Resolve its old parent
            // before dropping the previous inbound value from the held set.
            let known: BTreeSet<_> = d
                .observed
                .iter()
                .chain(&d.held)
                .map(ObjectKey::of)
                .collect();
            for k in groups.iter().flat_map(|(_, w)| &w.keys) {
                d.held.retain(|r| ObjectKey::of(r) != *k);
                let Some(record) = self.catalog.get(*k) else {
                    continue;
                };
                let was_related = match record {
                    Record::Tombstone {
                        target, object_id, ..
                    } => known.contains(&ObjectKey::uuid(*target, *object_id)),
                    _ => false,
                };
                if was_related || related(target, record) {
                    d.held.push(record.clone());
                }
            }
        }
    }

    pub(super) fn held(&self, record: &Record) -> bool {
        self.state
            .deletions
            .iter()
            .any(|(&k, d)| related(d.target(k), record) || d.held.contains(record))
    }

    pub(super) fn cancelled(&self) -> Option<LocalKey> {
        self.state.deletions.iter().find_map(|(&key, d)| {
            matches!(
                d.state,
                DeleteIntentState::Cancelled | DeleteIntentState::SupersededByRemoteTombstone
            )
            .then_some(key)
        })
    }

    pub(super) fn settle_deletion(&self, next: &mut Recovery) -> Result<bool> {
        let Some(frozen) = self.state.writer.frozen() else {
            return Ok(false);
        };
        let Some(source) = frozen.deletion_source else {
            return Ok(false);
        };
        let [Intent {
            local: Record::Tombstone {
                target, object_id, ..
            },
            ..
        }] = frozen.operations.as_slice()
        else {
            return Ok(false);
        };
        if next
            .writer
            .last()
            .is_none_or(|r| r.result != Outcome::Applied)
        {
            return Ok(false);
        }
        let (&key, _) = next
            .deletions
            .iter()
            .find(|(k, d)| d.target(**k) == ObjectKey::uuid(*target, *object_id))
            .ok_or(Error::Pending)?;
        if key.kind == RecordKind::PlaylistItem {
            for item in &next.deletions[&key].observed {
                if let Record::Member {
                    playlist_id,
                    member_id,
                    ..
                } = item
                {
                    if let Some(view) = next.playlists.get_mut(playlist_id) {
                        view.hidden.remove(member_id);
                    }
                }
            }
            next.playlists
                .retain(|_, v| v.waiting.is_some() || !v.hidden.is_empty());
        }
        clear(next, key, source);
        Ok(true)
    }
}

fn clear(next: &mut Recovery, key: LocalKey, source: Uuid) {
    next.deletions.remove(&key);
    let covered = |k: LocalKey| {
        k == key || (key.kind == RecordKind::Playlist && k.kind == RecordKind::PlaylistItem)
    };
    next.candidates
        .retain(|k, id| *id != source || !covered(*k));
    next.baselines
        .retain(|k, _| next.candidates.contains_key(k));
}
