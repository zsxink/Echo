//! Local/remote identity conflict listing and resolution over the Core journal.

use super::super::backend::{ObjectStoreSyncContext, ObjectStoreSyncError};
use super::errors::{map_core_error, map_store_error};
use super::support::{completed, insert_capped};
use super::{CoreBackend, StoredIdentityPreview};
use crate::ipc::object_store_sync::{
    ObjectStoreIdentityChoiceDto, ObjectStoreIdentityConflictDto, ObjectStoreIdentityConflictsDto,
    ObjectStoreIdentityResolveDto, ObjectStoreIdentityResolveRequest, ObjectStoreMappingOptionDto,
    ObjectStoreMappingStatusDto,
};
use echo_core::application::object_store::identity::{Choice, Decision, IdentityPreview};
use echo_core::application::object_store::Catalog;
use echo_core::domain::ids::Revision;
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::{
    HybridLogicalClock, LibraryRelativePath, PortableRecord, PortableRecordEnvelope, SongRecord,
};
use echo_core::domain::object_store::{Kind, ObjectKey, Record};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

impl CoreBackend {
    pub(super) fn identity_conflicts(
        &self,
        context: &ObjectStoreSyncContext<'_>,
    ) -> Result<ObjectStoreIdentityConflictsDto, ObjectStoreSyncError> {
        let root = context.root;
        let (scope, replay) = self.binding(root)?;
        let installation = Self::installation_for_binding(root, scope, context.vault)?;
        let round = self.round_context(root, scope.local, scope);
        let session = self.connect_read(context, &round)?;
        let evidence = self.evidence(root, &replay)?;
        let catalog = Catalog::load(session.version.as_ref()).map_err(map_store_error)?;
        let journal = self.journal(root, scope, installation);
        let preview = journal
            .preview_identities(&catalog, &evidence)
            .map_err(map_core_error)?;
        let preview_id = Uuid::new_v4().to_string();
        let dto = Self::identity_dto(&preview_id, &preview, &catalog);
        insert_capped(
            &mut self.lock().identities,
            preview_id,
            StoredIdentityPreview {
                root,
                epoch: self.runtime.inner.current_epoch(),
                binding: scope,
                preview,
                evidence,
            },
        );
        Ok(dto)
    }

    pub(super) fn resolve_identity(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        request: ObjectStoreIdentityResolveRequest,
    ) -> Result<ObjectStoreIdentityResolveDto, ObjectStoreSyncError> {
        let Some(stored) = self.lock().identities.remove(&request.preview_id) else {
            return Err(ObjectStoreSyncError::Stale);
        };
        let root = context.root;
        if stored.root != root
            || stored.epoch != self.runtime.inner.current_epoch()
            || stored.binding != self.binding(root)?.0
        {
            return Err(ObjectStoreSyncError::Stale);
        }
        let scope = stored.binding;
        let replay = self.replay(root)?;
        let installation = Self::installation_for_binding(root, scope, context.vault)?;
        let evidence = self.evidence(root, &replay)?;
        if evidence != stored.evidence {
            return Err(ObjectStoreSyncError::Stale);
        }
        let round = self.round_context(root, scope.local, scope);
        let session = self.connect_read(context, &round)?;
        let catalog = Catalog::load(session.version.as_ref()).map_err(map_store_error)?;
        let mut choices = Vec::new();
        let mut records = Vec::new();
        let device = self.runtime.inner.devices.current_device_id();
        for choice in &request.choices {
            choices.push(parse_identity_choice(choice)?);
            if choice.kind == "restore" {
                records.push(restore_song_record(choice, &catalog, device)?);
            }
        }
        let batch = LibraryBatch::new(Uuid::new_v4(), scope.local, ChangeOrigin::Recovery, records);
        let journal = self.journal(root, scope, installation);
        match journal.confirm_identities(
            session.version.as_ref(),
            &stored.preview,
            &evidence,
            &choices,
            batch,
        ) {
            Ok(_) => {
                let fresh_catalog =
                    Catalog::load(session.version.as_ref()).map_err(map_store_error)?;
                let fresh = journal
                    .preview_identities(&fresh_catalog, &evidence)
                    .map_err(map_core_error)?;
                let remaining = actionable_identity_count(&fresh);
                insert_capped(
                    &mut self.lock().identities,
                    request.preview_id,
                    StoredIdentityPreview {
                        root,
                        epoch: self.runtime.inner.current_epoch(),
                        binding: scope,
                        preview: fresh,
                        evidence,
                    },
                );
                Ok(ObjectStoreIdentityResolveDto {
                    outcome: completed("objectStoreSync.identity.resolved"),
                    resolved: choices.len(),
                    remaining,
                })
            }
            Err(error) => Err(map_core_error(error)),
        }
    }

    fn identity_dto(
        preview_id: &str,
        preview: &IdentityPreview,
        catalog: &Catalog,
    ) -> ObjectStoreIdentityConflictsDto {
        let mut remote_titles = BTreeMap::new();
        let mut remote_digests = BTreeMap::new();
        for record in catalog.records() {
            if let Record::Song {
                song_id,
                audio,
                title,
                ..
            } = record
            {
                remote_titles.insert(*song_id, title.clone());
                remote_digests.insert(*song_id, *audio);
            }
        }
        let local_ids: BTreeSet<Uuid> = preview.songs().keys().copied().collect();
        let mut items = Vec::new();
        for (&local, &digest) in preview.songs() {
            let decision = preview.decision(local);
            let (status, suggested, shared_candidates) = match decision {
                Decision::Unique(shared) => (
                    Some(ObjectStoreMappingStatusDto::Unique),
                    Some(shared),
                    preview.candidates(local).to_vec(),
                ),
                Decision::Proposed(_) => (
                    Some(ObjectStoreMappingStatusDto::Review),
                    None,
                    preview.candidates(local).to_vec(),
                ),
                Decision::Review => {
                    let candidates = preview.candidates(local);
                    if candidates.is_empty() {
                        (None, None, Vec::new())
                    } else {
                        (
                            Some(if candidates.len() > 1 {
                                ObjectStoreMappingStatusDto::Ambiguous
                            } else {
                                ObjectStoreMappingStatusDto::Review
                            }),
                            None,
                            candidates.to_vec(),
                        )
                    }
                }
                Decision::AwaitCompletion
                | Decision::MissingEvidence
                | Decision::New
                | Decision::Existing(_)
                | Decision::Deleted => (None, None, Vec::new()),
            };
            let Some(status) = status else {
                continue;
            };
            let title = preview
                .identities()
                .by_local(local)
                .and_then(|mapping| remote_titles.get(&mapping.shared).cloned().flatten());
            let candidates = shared_candidates
                .into_iter()
                .map(|shared| ObjectStoreMappingOptionDto {
                    shared_song_id: shared.to_string(),
                    title: remote_titles.get(&shared).cloned().flatten(),
                    digest: remote_digests.get(&shared).map(ToString::to_string),
                    exists_locally: local_ids.contains(&shared),
                })
                .collect();
            items.push(ObjectStoreIdentityConflictDto {
                local_song_id: local.to_string(),
                title: title.or_else(|| {
                    preview
                        .songs()
                        .get_key_value(&local)
                        .map(|_| format!("歌曲 {local}"))
                }),
                digest: Some(digest.to_string()),
                status,
                candidates,
                suggested_shared_id: suggested.map(|id| id.to_string()),
            });
        }
        ObjectStoreIdentityConflictsDto {
            preview_id: preview_id.to_owned(),
            items,
            total_songs: preview.songs().len(),
            complete: preview.complete(),
            message_key: "objectStoreSync.identity.ready".into(),
        }
    }
}

fn parse_identity_choice(
    choice: &ObjectStoreIdentityChoiceDto,
) -> Result<Choice, ObjectStoreSyncError> {
    let local =
        Uuid::parse_str(&choice.local_song_id).map_err(|_| ObjectStoreSyncError::Invalid {
            field: "localSongId",
        })?;
    let shared = |field: &'static str| {
        choice
            .shared_song_id
            .as_deref()
            .ok_or(ObjectStoreSyncError::Invalid { field })
            .and_then(|value| {
                Uuid::parse_str(value).map_err(|_| ObjectStoreSyncError::Invalid {
                    field: "sharedSongId",
                })
            })
    };
    match choice.kind.as_str() {
        "accept" => Ok(Choice::Accept(local)),
        "select" => Ok(Choice::Select {
            local,
            shared: shared("sharedSongId")?,
        }),
        "propose" => Ok(Choice::Propose {
            local,
            shared: shared("sharedSongId")?,
        }),
        "acknowledge" => Ok(Choice::Acknowledge(local)),
        "retire" => Ok(Choice::Retire(local)),
        "restore" => Ok(Choice::Restore {
            local,
            shared: shared("sharedSongId")?,
        }),
        _ => Err(ObjectStoreSyncError::Invalid { field: "kind" }),
    }
}

fn restore_song_record(
    choice: &ObjectStoreIdentityChoiceDto,
    catalog: &Catalog,
    device: echo_core::domain::library::DeviceId,
) -> Result<PortableRecordEnvelope, ObjectStoreSyncError> {
    let local =
        Uuid::parse_str(&choice.local_song_id).map_err(|_| ObjectStoreSyncError::Invalid {
            field: "localSongId",
        })?;
    let shared = choice
        .shared_song_id
        .as_deref()
        .ok_or(ObjectStoreSyncError::Invalid {
            field: "sharedSongId",
        })
        .and_then(|value| {
            Uuid::parse_str(value).map_err(|_| ObjectStoreSyncError::Invalid {
                field: "sharedSongId",
            })
        })?;
    let Some(Record::Song {
        audio,
        path,
        added_at,
        title,
        artist,
        album,
        ..
    }) = catalog.get(ObjectKey::uuid(Kind::Song, shared))
    else {
        return Err(ObjectStoreSyncError::NotFound);
    };
    let media_path = LibraryRelativePath::new(&format!("media/{}", path.normalized()))
        .map_err(map_core_error)?;
    let song = SongRecord {
        song_uuid: local,
        revision: Revision::INITIAL,
        updated_by_device_id: device,
        hlc: HybridLogicalClock::new(1, 0),
        media_path,
        content_hash: audio.to_string(),
        added_at: *added_at,
        title: title.clone(),
        artist: artist.clone(),
        album: album.clone(),
    };
    PortableRecordEnvelope::new(PortableRecord::Song(song), None).map_err(map_core_error)
}

fn actionable_identity_count(preview: &IdentityPreview) -> usize {
    preview
        .songs()
        .keys()
        .filter(|&&local| match preview.decision(local) {
            Decision::Unique(_) | Decision::Proposed(_) => true,
            Decision::Review => !preview.candidates(local).is_empty(),
            Decision::AwaitCompletion
            | Decision::MissingEvidence
            | Decision::New
            | Decision::Existing(_)
            | Decision::Deleted => false,
        })
        .count()
}
