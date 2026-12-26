//! Mapping from Core join previews to the redacted merge-preview DTO.

use super::support::amount;
use super::CoreBackend;
use crate::ipc::object_store_sync::{
    ObjectStoreMappingCandidateDto, ObjectStoreMappingOptionDto, ObjectStoreMappingStatusDto,
    ObjectStoreMergePreviewDto, ObjectStorePathCollisionDto, ObjectStorePathResolutionDto,
    ObjectStorePreviewConflictDto, ObjectStoreSpaceDto,
};
use echo_core::application::object_store::join::{
    JoinConflict, JoinPending, JoinPreview, LocalManifest,
};
use echo_core::application::object_store::Catalog;
use echo_core::domain::object_store::Record;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

impl CoreBackend {
    #[allow(clippy::too_many_lines)] // One ordered preview DTO projection.
    pub(super) fn preview_dto(
        preview_id: &str,
        preview: &JoinPreview,
        manifest: &LocalManifest,
        catalog: &Catalog,
    ) -> ObjectStoreMergePreviewDto {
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
        let local_ids: BTreeSet<Uuid> = manifest.songs.keys().copied().collect();
        let option = |shared: Uuid| ObjectStoreMappingOptionDto {
            shared_song_id: shared.to_string(),
            title: remote_titles.get(&shared).cloned().flatten(),
            digest: remote_digests.get(&shared).map(ToString::to_string),
            exists_locally: local_ids.contains(&shared),
        };
        let local_title = |local: Uuid| {
            manifest
                .songs
                .get(&local)
                .and_then(|song| song.record.title.clone())
        };
        let local_digest = |local: Uuid| manifest.songs.get(&local).map(|song| song.digest);

        let mut candidates: BTreeMap<Uuid, ObjectStoreMappingCandidateDto> = BTreeMap::new();
        let mut conflicts = Vec::new();
        let mut path_collisions = Vec::new();
        for conflict in &preview.conflicts {
            match conflict {
                JoinConflict::AmbiguousAudio {
                    digest,
                    local,
                    remote,
                } => {
                    conflicts.push(ObjectStorePreviewConflictDto {
                        kind: "ambiguous_audio".into(),
                        message_key: "objectStoreSync.merge.ambiguousAudio".into(),
                        blocking: true,
                        digest: Some(digest.to_string()),
                        path: None,
                        local_ids: local.iter().map(ToString::to_string).collect(),
                        shared_ids: remote.iter().map(ToString::to_string).collect(),
                        detail: None,
                    });
                    for local_id in local {
                        candidates.insert(
                            *local_id,
                            ObjectStoreMappingCandidateDto {
                                local_song_id: local_id.to_string(),
                                title: local_title(*local_id),
                                digest: local_digest(*local_id).map(|value| value.to_string()),
                                status: ObjectStoreMappingStatusDto::Ambiguous,
                                candidates: remote.iter().map(|id| option(*id)).collect(),
                            },
                        );
                    }
                }
                JoinConflict::PathCollision {
                    path,
                    local,
                    remote,
                } => {
                    conflicts.push(ObjectStorePreviewConflictDto {
                        kind: "path_collision".into(),
                        message_key: "objectStoreSync.merge.pathCollision".into(),
                        blocking: false,
                        digest: None,
                        path: Some(path.clone()),
                        local_ids: local.iter().map(ToString::to_string).collect(),
                        shared_ids: vec![remote.to_string()],
                        detail: None,
                    });
                    let suggested = preview
                        .downloads
                        .iter()
                        .find(|item| item.shared == *remote && item.renamed)
                        .map(|item| item.local_path.as_str().to_owned());
                    path_collisions.push(ObjectStorePathCollisionDto {
                        path: path.clone(),
                        local_song_id: local.map(|id| id.to_string()),
                        remote_song_id: remote.to_string(),
                        resolution: ObjectStorePathResolutionDto::RenameLocal,
                        suggested_path: suggested,
                    });
                }
                JoinConflict::DigestLengthMismatch {
                    digest,
                    local,
                    remote,
                } => conflicts.push(ObjectStorePreviewConflictDto {
                    kind: "digest_length_mismatch".into(),
                    message_key: "objectStoreSync.merge.digestLengthMismatch".into(),
                    blocking: true,
                    digest: Some(digest.to_string()),
                    path: None,
                    local_ids: Vec::new(),
                    shared_ids: Vec::new(),
                    detail: Some(format!("{local}/{remote}")),
                }),
                JoinConflict::TerminatedIdentity { local, shared } => {
                    conflicts.push(ObjectStorePreviewConflictDto {
                        kind: "terminated_identity".into(),
                        message_key: "objectStoreSync.merge.terminatedIdentity".into(),
                        blocking: true,
                        digest: None,
                        path: None,
                        local_ids: local.iter().map(ToString::to_string).collect(),
                        shared_ids: vec![shared.to_string()],
                        detail: None,
                    });
                    if let Some(local_id) = local {
                        candidates.insert(
                            *local_id,
                            ObjectStoreMappingCandidateDto {
                                local_song_id: local_id.to_string(),
                                title: local_title(*local_id),
                                digest: local_digest(*local_id).map(|value| value.to_string()),
                                status: ObjectStoreMappingStatusDto::Review,
                                candidates: vec![option(*shared)],
                            },
                        );
                    }
                }
                JoinConflict::MappingConflict {
                    local,
                    shared,
                    reason: _,
                } => {
                    conflicts.push(ObjectStorePreviewConflictDto {
                        kind: "mapping_conflict".into(),
                        message_key: "objectStoreSync.merge.mappingConflict".into(),
                        blocking: true,
                        digest: None,
                        path: None,
                        local_ids: vec![local.to_string()],
                        shared_ids: vec![shared.to_string()],
                        detail: None,
                    });
                    candidates.insert(
                        *local,
                        ObjectStoreMappingCandidateDto {
                            local_song_id: local.to_string(),
                            title: local_title(*local),
                            digest: local_digest(*local).map(|value| value.to_string()),
                            status: ObjectStoreMappingStatusDto::Review,
                            candidates: vec![option(*shared)],
                        },
                    );
                }
                JoinConflict::UuidCollision {
                    id,
                    local_digest: _,
                    remote_digest: _,
                } => {
                    conflicts.push(ObjectStorePreviewConflictDto {
                        kind: "uuid_collision".into(),
                        message_key: "objectStoreSync.merge.uuidCollision".into(),
                        blocking: true,
                        digest: None,
                        path: None,
                        local_ids: vec![id.to_string()],
                        shared_ids: vec![id.to_string()],
                        detail: None,
                    });
                    candidates.insert(
                        *id,
                        ObjectStoreMappingCandidateDto {
                            local_song_id: id.to_string(),
                            title: local_title(*id),
                            digest: local_digest(*id).map(|value| value.to_string()),
                            status: ObjectStoreMappingStatusDto::Review,
                            candidates: vec![option(*id)],
                        },
                    );
                }
            }
        }
        for pending in &preview.pending {
            match pending {
                JoinPending::MissingLocalOriginal { local } => {
                    candidates.insert(
                        *local,
                        ObjectStoreMappingCandidateDto {
                            local_song_id: local.to_string(),
                            title: local_title(*local),
                            digest: local_digest(*local).map(|value| value.to_string()),
                            status: ObjectStoreMappingStatusDto::MissingEvidence,
                            candidates: Vec::new(),
                        },
                    );
                }
                JoinPending::UncertainLocalOriginal { local }
                | JoinPending::UntrustedLocalOnly { local } => {
                    candidates.insert(
                        *local,
                        ObjectStoreMappingCandidateDto {
                            local_song_id: local.to_string(),
                            title: local_title(*local),
                            digest: local_digest(*local).map(|value| value.to_string()),
                            status: ObjectStoreMappingStatusDto::Untrusted,
                            candidates: Vec::new(),
                        },
                    );
                }
                JoinPending::UntrustedMatch { local, shared } => {
                    candidates.insert(
                        *local,
                        ObjectStoreMappingCandidateDto {
                            local_song_id: local.to_string(),
                            title: local_title(*local),
                            digest: local_digest(*local).map(|value| value.to_string()),
                            status: ObjectStoreMappingStatusDto::Untrusted,
                            candidates: vec![option(*shared)],
                        },
                    );
                }
                JoinPending::UntrustedRemoteOnly { shared } => {
                    conflicts.push(ObjectStorePreviewConflictDto {
                        kind: "untrusted_remote".into(),
                        message_key: "objectStoreSync.merge.untrustedRemote".into(),
                        blocking: true,
                        digest: remote_digests.get(shared).map(ToString::to_string),
                        path: None,
                        local_ids: Vec::new(),
                        shared_ids: vec![shared.to_string()],
                        detail: None,
                    });
                }
                JoinPending::AwaitInitialCompletion => {}
            }
        }
        let pending_review = conflicts
            .iter()
            .filter(|conflict| conflict.blocking)
            .count()
            + preview
                .pending
                .iter()
                .filter(|pending| {
                    matches!(
                        pending,
                        JoinPending::UntrustedLocalOnly { .. }
                            | JoinPending::UntrustedRemoteOnly { .. }
                            | JoinPending::UntrustedMatch { .. }
                    )
                })
                .count();
        let message_key = if preview.requires_review() || preview.awaiting_initial_completion {
            "objectStoreSync.merge.review"
        } else {
            "objectStoreSync.merge.ready"
        };
        ObjectStoreMergePreviewDto {
            preview_id: preview_id.to_owned(),
            reuse: amount(preview.reuse),
            upload: amount(preview.upload),
            download: amount(preview.download),
            pending_review,
            conflicts,
            space: ObjectStoreSpaceDto {
                available_bytes: preview.available_bytes,
                required_bytes: preview.required_bytes,
                gap_bytes: preview.space_gap(),
                fits: preview.fits,
            },
            remote_version: preview.remote_version,
            remote_generation: preview.remote_generation,
            initial_complete: preview.initial_complete,
            awaiting_initial_completion: preview.awaiting_initial_completion,
            has_existing_local_songs: preview.has_existing_local_songs(),
            mapping_candidates: candidates.into_values().collect(),
            path_collisions,
            stale: false,
            stale_reason: None,
            message_key: message_key.into(),
        }
    }
}
