use super::{Import, ImportError, ImportItem};
use crate::application::object_store::claims::ReclaimOutcome;
use crate::application::object_store::identity::Evidence;
use crate::application::object_store::incremental::{
    Error as IncrementalError, Incremental, OriginalStatus,
};
use crate::application::object_store::publication::{Goal, Progress};
use crate::application::object_store::{Catalog, ObjectKey};
use crate::application::ports::object_store::StoreResult;
use crate::domain::library::durability::{ChangeOrigin, LibraryBatch, StateKind};
use crate::domain::library::{
    DeviceId, HybridLogicalClock, LibraryRelativePath, PortableRecord, RecordKind, SongRecord,
};
use crate::domain::object_store::identity::IdentityMap;
use crate::domain::object_store::journal::{Body, Fact, LocalKey};
use crate::domain::object_store::writer::{FrozenBatch, WriterState};
use crate::domain::object_store::{
    ClaimState, Digest, Kind, Mode, Outcome, Record, Resource, ResourceKind,
};
use crate::error::Error as LocalError;
use crate::Revision;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub(super) enum FrozenStep {
    Continue,
    Review(Vec<Uuid>),
    Contended,
}

impl Import<'_> {
    pub(super) fn resume_frozen(
        &self,
        pass: Incremental,
        evidence: &Evidence,
        items: &[ImportItem],
        device: DeviceId,
        local_songs: &mut BTreeMap<Uuid, PortableRecord>,
    ) -> Result<FrozenStep, ImportError> {
        let frozen = pass
            .state()
            .writer
            .frozen()
            .cloned()
            .ok_or(IncrementalError::Pending)?;
        let preview = self.journal.preview_identities(pass.catalog(), evidence)?;
        let old_shared = capture_frozen_songs(&frozen, pass.identities(), device, local_songs)?;
        let mut reconcile = false;
        let mut ambiguous = Vec::new();
        for item in items {
            let candidates = preview.candidates(item.local);
            if candidates.len() > 1 {
                ambiguous.push(item.local);
                continue;
            }
            let audio = evidence.verified.get(&item.local).map(|audio| audio.digest);
            let touches = old_shared.iter().any(|shared| {
                pass.identities()
                    .by_shared(*shared)
                    .is_some_and(|mapping| mapping.local == item.local)
                    || frozen.operations.iter().any(|operation| {
                        matches!(&operation.local, Record::Song { audio: current, .. }
                            if Some(*current) == audio)
                    })
            });
            if touches && !candidates.is_empty() {
                reconcile = true;
            }
        }
        if !ambiguous.is_empty() {
            let (_, progress) = pass.resume_guarded(
                &self.journal,
                self.publisher,
                Goal::Cancel,
                |_| true,
                |_| Ok(()),
            )?;
            return Ok(match progress {
                Progress::Confirmed(receipt) if receipt.result == Outcome::NotApplied => {
                    FrozenStep::Review(ambiguous)
                }
                Progress::Confirmed(_) => FrozenStep::Continue,
                Progress::Maintenance | Progress::Contended => FrozenStep::Contended,
            });
        }
        if reconcile {
            let (pass, progress) = pass.resume_guarded(
                &self.journal,
                self.publisher,
                Goal::Cancel,
                |_| true,
                |_| Ok(()),
            )?;
            return match progress {
                Progress::Confirmed(receipt) => {
                    if receipt.result == Outcome::NotApplied {
                        self.rebind_dependents(&pass, &old_shared)?;
                    }
                    Ok(FrozenStep::Continue)
                }
                Progress::Maintenance | Progress::Contended => Ok(FrozenStep::Contended),
            };
        }
        let (_, progress) = pass.resume_guarded(
            &self.journal,
            self.publisher,
            Goal::Apply,
            |catalog| self.can_apply_frozen(catalog, &frozen),
            |_| Ok(()),
        )?;
        Ok(match progress {
            Progress::Confirmed(_) => FrozenStep::Continue,
            Progress::Maintenance | Progress::Contended => FrozenStep::Contended,
        })
    }

    fn can_apply_frozen(&self, catalog: &Catalog, frozen: &FrozenBatch) -> bool {
        let head = &catalog.snapshot().head;
        let scope = self.journal.scope;
        if head.library_id != scope.shared {
            return false;
        }
        if head.generation != scope.generation {
            return false;
        }
        if head.mode != Mode::Normal
            || !head.initial_publish.complete
            || head.resource_space_id != frozen.base.resource_space_id
        {
            return false;
        }
        for operation in &frozen.operations {
            match &operation.local {
                Record::Song { song_id, audio, .. } => {
                    if catalog.get(ObjectKey::resource(*audio)).is_some()
                        || catalog.get(ObjectKey::uuid(Kind::Song, *song_id)).is_some()
                    {
                        return false;
                    }
                }
                Record::Resource { resource }
                    if catalog.get(ObjectKey::resource(resource.digest)).is_some() =>
                {
                    return false;
                }
                _ => {}
            }
        }
        true
    }

    pub(super) fn rebind_dependents(
        &self,
        pass: &Incremental,
        shared: &BTreeSet<Uuid>,
    ) -> Result<(), ImportError> {
        let stale = stale_operations(&pass.state().writer, shared);
        if stale.is_empty() {
            return Ok(());
        }
        let restored: BTreeSet<LocalKey> = pass
            .state()
            .writer
            .pending()
            .iter()
            .filter(|operation| stale.contains(&operation.operation_id))
            .filter_map(|operation| dependent_key(&operation.local, pass.identities()))
            .collect();
        let evidence = self.candidate_evidence()?;
        let mut next = pass.state().clone();
        let mut writer = next.writer.clone();
        writer.discard_pending(&stale)?;
        next.writer = writer;
        for key in restored {
            if let Some(&source) = evidence.sources.get(&key) {
                next.candidates.insert(key, source);
                if let Some(baseline) = evidence.baselines.get(&key) {
                    next.baselines.insert(key, baseline.clone());
                }
            }
        }
        let batch = LibraryBatch::new(
            Uuid::new_v4(),
            self.journal.scope.local,
            ChangeOrigin::Remote,
            Vec::new(),
        );
        self.journal.commit(Some(pass.state()), &next, batch)?;
        Ok(())
    }

    fn candidate_evidence(&self) -> Result<CandidateEvidence, ImportError> {
        let durability = self.journal.control.durability().ok_or_else(|| {
            ImportError::Core(LocalError::unavailable(
                "object store journal",
                "durability is unavailable",
            ))
        })?;
        let replay = durability.recover(self.journal.root)?;
        let mut evidence = CandidateEvidence::default();
        for change in replay.states() {
            if change.kind != StateKind::ObjectStore {
                continue;
            }
            let fact = Fact::decode(change)?;
            if fact.scope != self.journal.scope {
                continue;
            }
            match fact.body {
                Body::Candidate {
                    key,
                    operation: Some(operation),
                } => {
                    evidence.sources.insert(key, operation);
                }
                Body::Baseline {
                    key,
                    previous: Some(previous),
                } => {
                    evidence.baselines.insert(key, *previous);
                }
                _ => {}
            }
        }
        Ok(evidence)
    }

    pub(super) fn original_status(&self, resource: &Resource) -> StoreResult<OriginalStatus> {
        let Some(observed) = self
            .claims
            .read_claim(resource.resource_space_id, resource.digest)?
        else {
            return Ok(OriginalStatus::AwaitingClaim);
        };
        if !observed
            .claim
            .matches_resource(self.journal.scope.shared, resource)
            || !matches!(observed.claim.state, ClaimState::Complete { .. })
        {
            return Ok(OriginalStatus::AwaitingClaim);
        }
        let Some(expected) = observed.claim.completion_etag() else {
            return Ok(OriginalStatus::AwaitingClaim);
        };
        match self.claims.head_original(resource)? {
            Some(metadata)
                if metadata.byte_len == resource.byte_len && metadata.token == expected =>
            {
                Ok(OriginalStatus::Verified)
            }
            _ => Ok(OriginalStatus::AwaitingClaim),
        }
    }

    pub(super) fn reclaim(
        &self,
        pass: &Incremental,
        evidence: &Evidence,
        items: &[ImportItem],
    ) -> Result<Vec<(Digest, ReclaimOutcome)>, ImportError> {
        let catalog = pass.catalog();
        let space = catalog.snapshot().head.resource_space_id;
        let mut seen = BTreeSet::new();
        let mut results = Vec::new();
        for item in items {
            let Some(audio) = evidence.verified.get(&item.local) else {
                continue;
            };
            if !seen.insert(audio.digest) {
                continue;
            }
            let resource = Resource {
                digest: audio.digest,
                byte_len: audio.byte_len,
                resource_space_id: space,
                kind: ResourceKind::Audio,
                mime: item.mime.clone(),
                songs: vec![item.local],
            };
            let published = matches!(
                catalog.get(ObjectKey::resource(audio.digest)),
                Some(Record::Resource { resource: current })
                    if current.kind == ResourceKind::Audio
                        && current.byte_len == audio.byte_len
                        && current.resource_space_id == space
            );
            let outcome =
                self.upload
                    .reclaim(&resource, published, self.writer_may_delete_claims)?;
            results.push((audio.digest, outcome));
        }
        Ok(results)
    }

    pub(super) fn waiting(
        &self,
        pass: &Incremental,
        evidence: &Evidence,
        items: &[ImportItem],
    ) -> Vec<Digest> {
        let catalog = pass.catalog();
        let space = catalog.snapshot().head.resource_space_id;
        let mut waiting = BTreeSet::new();
        for item in items {
            let Some(audio) = evidence.verified.get(&item.local) else {
                continue;
            };
            if catalog.get(ObjectKey::resource(audio.digest)).is_some() {
                continue;
            }
            let resource = Resource {
                digest: audio.digest,
                byte_len: audio.byte_len,
                resource_space_id: space,
                kind: ResourceKind::Audio,
                mime: item.mime.clone(),
                songs: vec![item.local],
            };
            if self.original_status(&resource).ok() != Some(OriginalStatus::Verified) {
                waiting.insert(audio.digest);
            }
        }
        waiting.into_iter().collect()
    }
}

#[derive(Default)]
struct CandidateEvidence {
    sources: BTreeMap<LocalKey, Uuid>,
    baselines: BTreeMap<LocalKey, PortableRecord>,
}

fn capture_frozen_songs(
    frozen: &FrozenBatch,
    identities: &IdentityMap,
    device: DeviceId,
    local_songs: &mut BTreeMap<Uuid, PortableRecord>,
) -> Result<BTreeSet<Uuid>, ImportError> {
    let mut old_shared = BTreeSet::new();
    for operation in &frozen.operations {
        if let Record::Song {
            song_id,
            audio,
            path,
            added_at,
            title,
            artist,
            album,
            ..
        } = &operation.local
        {
            old_shared.insert(*song_id);
            if let Some(mapping) = identities.by_shared(*song_id) {
                let media_path = LibraryRelativePath::new(&format!("media/{}", path.normalized()))?;
                local_songs.entry(mapping.local).or_insert_with(|| {
                    PortableRecord::Song(SongRecord {
                        song_uuid: mapping.local,
                        revision: Revision::INITIAL,
                        updated_by_device_id: device,
                        hlc: HybridLogicalClock::new(1, 0),
                        media_path: media_path.clone(),
                        content_hash: audio.to_string(),
                        added_at: *added_at,
                        title: title.clone(),
                        artist: artist.clone(),
                        album: album.clone(),
                    })
                });
            }
        }
    }
    Ok(old_shared)
}

fn dependent_key(record: &Record, identities: &IdentityMap) -> Option<LocalKey> {
    let local_song = |song_id: Uuid| identities.by_shared(song_id).map(|mapping| mapping.local);
    match record {
        Record::Favorite { song_id, .. } => Some(LocalKey {
            kind: RecordKind::Favorite,
            id: local_song(*song_id)?,
        }),
        Record::Overlay { song_id, .. } => Some(LocalKey {
            kind: RecordKind::Override,
            id: local_song(*song_id)?,
        }),
        Record::Statistics { song_id, .. } => Some(LocalKey {
            kind: RecordKind::PlayStats,
            id: local_song(*song_id)?,
        }),
        Record::Member { member_id, .. } => Some(LocalKey {
            kind: RecordKind::PlaylistItem,
            id: *member_id,
        }),
        _ => None,
    }
}

pub(super) fn stale_operations(writer: &WriterState, shared: &BTreeSet<Uuid>) -> BTreeSet<Uuid> {
    writer
        .pending()
        .iter()
        .filter(|operation| uses_shared(&operation.local, shared))
        .map(|operation| operation.operation_id)
        .collect()
}

fn uses_shared(record: &Record, shared: &BTreeSet<Uuid>) -> bool {
    match record {
        Record::Song { song_id, .. }
        | Record::Favorite { song_id, .. }
        | Record::Overlay { song_id, .. }
        | Record::Statistics { song_id, .. }
        | Record::Member { song_id, .. } => shared.contains(song_id),
        Record::Resource { resource } => resource.songs.iter().any(|id| shared.contains(id)),
        Record::Tombstone {
            target: Kind::Song | Kind::Favorite | Kind::Overlay | Kind::Statistics | Kind::Member,
            object_id,
            ..
        } => shared.contains(object_id),
        _ => false,
    }
}
