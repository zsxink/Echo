//! Deletion review listing and confirmed publish/keep/undo resolution.

use super::super::backend::{ObjectStoreSyncContext, ObjectStoreSyncError};
use super::errors::{incremental_error_to_local, map_incremental_error, map_store_error};
use super::records::{changed_count, record_summary};
use super::support::{completed, conflict_action, insert_capped};
use super::{CoreBackend, StoredDeletionReview};
use crate::ipc::object_store_sync::{
    ObjectStoreDeletionDecisionDto, ObjectStoreDeletionResolveDto,
    ObjectStoreDeletionResolveRequest, ObjectStoreDeletionReviewDto, ObjectStoreDeletionReviewsDto,
};
use echo_core::application::object_store::incremental::{
    DeletionReview, Error as IncrementalError, Incremental,
};
use echo_core::application::object_store::publication::Publisher;
use echo_core::application::object_store::Catalog;
use echo_core::domain::library::RecordKind;
use echo_core::domain::object_store::journal::LocalKey;
use uuid::Uuid;

impl CoreBackend {
    pub(super) fn deletion_reviews(
        &self,
        context: &ObjectStoreSyncContext<'_>,
    ) -> Result<ObjectStoreDeletionReviewsDto, ObjectStoreSyncError> {
        let root = context.root;
        let (scope, replay) = self.binding(root)?;
        let installation = Self::installation_for_binding(root, scope, context.vault)?;
        let round = self.round_context(root, scope.local, scope);
        let session = self.connect_read(context, &round)?;
        let _evidence = self.evidence(root, &replay)?;
        let (journal, pass) =
            self.open_incremental(root, scope, installation, session.version.as_ref())?;
        let epoch = self.runtime.inner.current_epoch();
        let mut reviews = Vec::new();
        let mut stored = Vec::new();
        for (&key, deletion) in &pass.state().deletions {
            let Ok(review) = pass.review_deletion(&journal, key) else {
                continue;
            };
            let review_id = deletion_review_id(&review);
            reviews.push(deletion_review_dto(
                &review_id,
                key,
                Some(deletion.shared),
                &review,
            ));
            stored.push((
                review_id,
                StoredDeletionReview {
                    root,
                    epoch,
                    binding: scope,
                    review,
                    shared: deletion.shared,
                },
            ));
        }
        {
            let mut state = self.lock();
            for (id, item) in stored {
                insert_capped(&mut state.deletions, id, item);
            }
        }
        Ok(ObjectStoreDeletionReviewsDto {
            reviews,
            message_key: "objectStoreSync.deletion.ready".into(),
        })
    }

    #[allow(clippy::too_many_lines)] // One ordered deletion decision state machine.
    pub(super) fn resolve_deletion(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        request: ObjectStoreDeletionResolveRequest,
    ) -> Result<ObjectStoreDeletionResolveDto, ObjectStoreSyncError> {
        let ObjectStoreDeletionResolveRequest {
            review_id,
            decision,
        } = request;
        let Some(stored) = self.lock().deletions.remove(&review_id) else {
            return Err(ObjectStoreSyncError::Stale);
        };
        let root = context.root;
        if stored.root != root || stored.epoch != self.runtime.inner.current_epoch() {
            return Err(ObjectStoreSyncError::Stale);
        }
        let key = parse_review_id(&review_id)?;
        if key != stored.review.key() {
            return Err(ObjectStoreSyncError::Stale);
        }
        let (scope, _replay) = self.binding(root)?;
        if scope != stored.binding {
            return Err(ObjectStoreSyncError::Stale);
        }
        let installation = Self::installation_for_binding(root, scope, context.vault)?;
        let round = self.round_context(root, scope.local, scope);
        let is_write = matches!(
            decision,
            ObjectStoreDeletionDecisionDto::PublishDelete
                | ObjectStoreDeletionDecisionDto::Reconfirm
        );
        let session = if is_write {
            self.connect_write(context, &round)?
        } else {
            self.connect_read(context, &round)?
        };
        let (journal, mut pass) =
            self.open_incremental(root, scope, installation, session.version.as_ref())?;
        let current = match pass.review_deletion(&journal, key) {
            Ok(review) => review,
            Err(error) => {
                insert_capped(&mut self.lock().deletions, review_id, stored);
                return Err(map_incremental_error(error));
            }
        };
        if !matches!(decision, ObjectStoreDeletionDecisionDto::Reconfirm)
            && current != stored.review
        {
            let dto = deletion_review_dto(&review_id, key, Some(stored.shared), &current);
            insert_capped(
                &mut self.lock().deletions,
                review_id,
                StoredDeletionReview {
                    root,
                    epoch: self.runtime.inner.current_epoch(),
                    binding: scope,
                    review: current,
                    shared: stored.shared,
                },
            );
            return Ok(ObjectStoreDeletionResolveDto {
                outcome: conflict_action("objectStoreSync.deletion.changed"),
                review: Some(dto),
                message_key: "objectStoreSync.deletion.changed".into(),
            });
        }
        match decision {
            ObjectStoreDeletionDecisionDto::PublishDelete
            | ObjectStoreDeletionDecisionDto::Reconfirm => {
                let publisher = Publisher {
                    store: session.version.as_ref(),
                    writer_id: pass.state().scope.writer,
                    installation,
                };
                match pass.publish_deletion(&journal, &publisher, key, Some(&current)) {
                    Ok(_) => Ok(ObjectStoreDeletionResolveDto {
                        outcome: completed("objectStoreSync.deletion.resolved"),
                        review: None,
                        message_key: "objectStoreSync.deletion.resolved".into(),
                    }),
                    Err(IncrementalError::DeletionChanged(changed)) => {
                        let changed = *changed;
                        let dto =
                            deletion_review_dto(&review_id, key, Some(stored.shared), &changed);
                        insert_capped(
                            &mut self.lock().deletions,
                            review_id,
                            StoredDeletionReview {
                                root,
                                epoch: self.runtime.inner.current_epoch(),
                                binding: scope,
                                review: changed,
                                shared: stored.shared,
                            },
                        );
                        Ok(ObjectStoreDeletionResolveDto {
                            outcome: conflict_action("objectStoreSync.deletion.changed"),
                            review: Some(dto),
                            message_key: "objectStoreSync.deletion.changed".into(),
                        })
                    }
                    Err(error) => {
                        insert_capped(&mut self.lock().deletions, review_id, stored);
                        Err(map_incremental_error(error))
                    }
                }
            }
            ObjectStoreDeletionDecisionDto::KeepRemote | ObjectStoreDeletionDecisionDto::Undo => {
                let publisher = Publisher {
                    store: session.version.as_ref(),
                    writer_id: pass.state().scope.writer,
                    installation,
                };
                let state = pass.state().clone();
                let catalog = Catalog::load(session.version.as_ref()).map_err(map_store_error)?;
                let device = self.runtime.inner.devices.current_device_id();
                let result =
                    pass.keep_remote(&journal, &publisher, &current, |incoming, identities| {
                        Incremental::restore_batch_with(
                            &journal, incoming, device, identities, &state, &catalog,
                        )
                        .map_err(incremental_error_to_local)
                    });
                match result {
                    Ok(()) => Ok(ObjectStoreDeletionResolveDto {
                        outcome: completed("objectStoreSync.deletion.resolved"),
                        review: None,
                        message_key: "objectStoreSync.deletion.resolved".into(),
                    }),
                    Err(error) => {
                        insert_capped(&mut self.lock().deletions, review_id, stored);
                        Err(map_incremental_error(error))
                    }
                }
            }
        }
    }
}

fn deletion_review_id(review: &DeletionReview) -> String {
    format!(
        "{}:{}:{}",
        review.key().kind.dir_name(),
        review.key().id,
        review.source()
    )
}

fn parse_review_id(value: &str) -> Result<LocalKey, ObjectStoreSyncError> {
    let mut parts = value.split(':');
    let (Some(kind), Some(id), Some(source), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(ObjectStoreSyncError::Invalid { field: "reviewId" });
    };
    let kind =
        parse_record_kind(kind).ok_or(ObjectStoreSyncError::Invalid { field: "reviewId" })?;
    let id =
        Uuid::parse_str(id).map_err(|_| ObjectStoreSyncError::Invalid { field: "reviewId" })?;
    let _source =
        Uuid::parse_str(source).map_err(|_| ObjectStoreSyncError::Invalid { field: "reviewId" })?;
    Ok(LocalKey { kind, id })
}

fn parse_record_kind(value: &str) -> Option<RecordKind> {
    match value {
        "songs" => Some(RecordKind::Song),
        "favorites" => Some(RecordKind::Favorite),
        "playlists" => Some(RecordKind::Playlist),
        "playlist-items" => Some(RecordKind::PlaylistItem),
        "overrides" => Some(RecordKind::Override),
        "play-stats" => Some(RecordKind::PlayStats),
        "tombstones" => Some(RecordKind::Tombstone),
        _ => None,
    }
}

fn deletion_review_dto(
    review_id: &str,
    key: LocalKey,
    shared: Option<Uuid>,
    review: &DeletionReview,
) -> ObjectStoreDeletionReviewDto {
    let changed = review.changed();
    ObjectStoreDeletionReviewDto {
        review_id: review_id.to_owned(),
        key_kind: key.kind.dir_name().to_owned(),
        local_id: key.id.to_string(),
        shared_id: shared.map(|id| id.to_string()),
        state: if changed { "changed" } else { "finalized" }.to_owned(),
        observed: review.observed.iter().map(record_summary).collect(),
        current: review.current.iter().map(record_summary).collect(),
        changed,
        changed_count: changed_count(&review.observed, &review.current),
        message_key: if changed {
            "objectStoreSync.deletion.changed"
        } else {
            "objectStoreSync.deletion.ready"
        }
        .into(),
    }
}
