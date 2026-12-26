//! Scope preview/confirmation and per-item publication state classification.

use super::super::manifest::LocalManifest;
use super::super::support::evidence_fingerprint;
use super::super::StaleReason;
use super::{
    Initial, InitialDependency, InitialStatus, JoinError, Opened, ScopeChange, ScopePreview,
    ScopeState, ScopeView,
};
use crate::application::object_store::identity::Evidence;
use crate::application::ports::object_store::{Condition, StoreError};
use crate::domain::library::durability::{ChangeOrigin, LibraryBatch};
use crate::domain::library::RecordKind;
use crate::domain::object_store::identity::Audio;
use crate::domain::object_store::journal::{InitialException, InitialItem, InitialScope, LocalKey};
use crate::domain::object_store::{Digest, Kind, ObjectKey};
use std::collections::BTreeSet;
use uuid::Uuid;

impl Initial<'_> {
    /// Show source replacements, finalized deletions and dependants requiring
    /// one user confirmation before the scope version is advanced.
    ///
    /// # Errors
    /// Refuses another writer or changed binding.
    pub fn scope_preview(&self, evidence: &Evidence) -> Result<ScopePreview, JoinError> {
        let opened = self.open(evidence)?;
        let view = Self::scope_view(&opened, evidence)?;
        let initial = opened
            .recovery
            .initial
            .as_ref()
            .ok_or_else(|| JoinError::Invalid("initial scope is missing".into()))?;
        let plan = Digest::of(
            format!(
                "{:?}|{:?}|{:?}|{:?}",
                view.changes, view.dependents, view.deferred_new, view.unreadable
            )
            .as_bytes(),
        );
        Ok(ScopePreview {
            scope_version: initial.version,
            changes: view.changes,
            dependents: view.dependents,
            deferred_new: view.deferred_new,
            unreadable: view.unreadable,
            state: ScopeState {
                directory: opened
                    .replay
                    .head()
                    .map(|(seq, digest)| (seq, digest.to_owned())),
                remote_token: opened.remote.token.clone(),
                remote_version: opened.remote.head.version,
                scope_version: initial.version,
                evidence: evidence_fingerprint(evidence),
                plan,
            },
        })
    }

    /// Apply a confirmed scope update under the old root condition. The scope
    /// version advances by exactly one; generation and completed batches stay.
    ///
    /// # Errors
    /// Stale previews, unconfirmed frozen batches and lost ownership fail closed.
    pub fn confirm_scope(
        &self,
        preview: &ScopePreview,
        evidence: &Evidence,
    ) -> Result<InitialStatus, JoinError> {
        let fresh = self.scope_preview(evidence)?;
        if fresh.state != preview.state {
            return Err(JoinError::Stale(
                if fresh.state.directory != preview.state.directory {
                    StaleReason::Local
                } else if fresh.state.remote_token != preview.state.remote_token {
                    StaleReason::Remote
                } else if fresh.state.evidence != preview.state.evidence {
                    StaleReason::Evidence
                } else {
                    StaleReason::Plan
                },
            ));
        }
        if fresh.changes.is_empty() {
            return self.status(evidence);
        }
        let opened = self.open(evidence)?;
        if opened.recovery.writer.frozen().is_some() {
            return Err(JoinError::UnconfirmedBatch);
        }
        let head = opened.catalog.snapshot().head.clone();
        let mut next_head = head.next()?;
        next_head.initial_publish.scope_version = head
            .initial_publish
            .scope_version
            .checked_add(1)
            .ok_or_else(|| JoinError::Invalid("scope version overflow".into()))?;
        head.validate_successor(&next_head)?;
        match self
            .store
            .publish(Condition::Match(&opened.remote.token), &next_head)
        {
            Ok(_) => (),
            Err(StoreError::Unknown) => {
                let latest = self.store.head(None)?;
                if latest.is_none_or(|snapshot| {
                    snapshot.head.version != next_head.version
                        || snapshot.head.initial_publish.scope_version
                            != next_head.initial_publish.scope_version
                }) {
                    return Err(StoreError::Unknown.into());
                }
            }
            Err(StoreError::Changed) => return Err(JoinError::Stale(StaleReason::Remote)),
            Err(error) => return Err(error.into()),
        }
        let mut next_initial = opened
            .recovery
            .initial
            .clone()
            .ok_or_else(|| JoinError::Invalid("initial scope is missing".into()))?;
        next_initial.version = next_head.initial_publish.scope_version;
        for change in &fresh.changes {
            apply_scope_change(&mut next_initial, change);
        }
        let mut next = opened.recovery.clone();
        next.initial = Some(next_initial);
        let batch = LibraryBatch::new(
            Uuid::new_v4(),
            opened.scope.local,
            ChangeOrigin::Recovery,
            vec![],
        );
        opened
            .journal
            .commit(Some(&opened.recovery), &next, batch)?;
        self.status(evidence)
    }

    #[allow(clippy::too_many_lines)] // Explicit per-item publication state classification.
    pub(super) fn scope_view(
        opened: &Opened<'_>,
        evidence: &Evidence,
    ) -> Result<ScopeView, JoinError> {
        let initial = opened
            .recovery
            .initial
            .as_ref()
            .ok_or_else(|| JoinError::Invalid("initial scope is missing".into()))?;
        let mut published_songs = 0usize;
        let mut ready = Vec::new();
        let mut paused = Vec::new();
        let mut unreadable = Vec::new();
        let mut changes = Vec::new();
        let mut changed_songs = BTreeSet::new();
        for (&local, item) in &initial.items {
            let exception = initial.exceptions.get(&local);
            let baseline = audio_for_item(*item, opened, local);
            let remote_audio = opened.remote.songs.get(&local).map(|song| song.audio);
            let expected_item = match exception {
                Some(InitialException::Replaced { new, .. }) => *new,
                _ => *item,
            };
            let expected = audio_for_item(expected_item, opened, local);
            let published_baseline = remote_audio.is_some_and(|audio| {
                audio.digest == item.digest && item.byte_len.is_none_or(|len| audio.byte_len == len)
            });
            let published_expected = match exception {
                Some(InitialException::Published { audio }) => remote_audio.is_some_and(|remote| {
                    remote.digest == audio.digest
                        && audio
                            .byte_len
                            .is_none_or(|byte_len| remote.byte_len == byte_len)
                }),
                Some(InitialException::Deleted { .. }) => published_baseline,
                _ => expected.map_or_else(
                    || remote_audio.is_some_and(|audio| audio.digest == expected_item.digest),
                    |audio| remote_audio == Some(audio),
                ),
            };
            if matches!(
                exception,
                Some(InitialException::Deleted { .. } | InitialException::Published { .. })
            ) {
                if published_expected {
                    published_songs += 1;
                }
                continue;
            }
            let Some(current) = opened.manifest.songs.get(&local) else {
                if opened.manifest.deleted_songs.contains(&local) {
                    changed_songs.insert(local);
                    if let Some(audio) = baseline.or(expected) {
                        changes.push(ScopeChange::Deleted {
                            local,
                            audio,
                            published: published_baseline || published_expected,
                        });
                        if published_baseline || published_expected {
                            published_songs += 1;
                        } else {
                            paused.push(local);
                        }
                    } else {
                        paused.push(local);
                    }
                } else if published_baseline || published_expected {
                    published_songs += 1;
                } else {
                    unreadable.push(local);
                    paused.push(local);
                }
                continue;
            };
            let Some(audio) = current.audio else {
                if published_baseline || published_expected {
                    published_songs += 1;
                } else {
                    unreadable.push(local);
                    paused.push(local);
                }
                continue;
            };
            let expected_len = expected_item.byte_len.unwrap_or(audio.byte_len);
            if audio.digest == expected_item.digest && audio.byte_len == expected_len {
                if published_expected || published_baseline {
                    published_songs += 1;
                } else {
                    ready.push(local);
                }
            } else {
                let old = baseline.or(expected).unwrap_or(Audio {
                    digest: expected_item.digest,
                    byte_len: audio.byte_len,
                });
                changed_songs.insert(local);
                changes.push(ScopeChange::Replaced {
                    local,
                    old,
                    new: audio,
                    published: published_baseline || published_expected,
                });
                if published_baseline || published_expected {
                    published_songs += 1;
                } else {
                    paused.push(local);
                }
            }
        }
        let deferred_new = opened
            .manifest
            .songs
            .keys()
            .filter(|id| !initial.items.contains_key(id))
            .count();
        let dependents = opened
            .manifest
            .dependents_of_songs(&changed_songs)
            .into_iter()
            .map(|key| InitialDependency {
                key,
                song: dependent_song(&opened.manifest, key),
            })
            .collect();
        let pending_dependents = Self::count_pending_dependents(opened, initial);
        let pending_songs = ready.len()
            + changes
                .iter()
                .filter(|change| match change {
                    ScopeChange::Replaced { published, .. }
                    | ScopeChange::Deleted { published, .. } => !*published,
                })
                .count();
        let status = InitialStatus {
            scope_version: initial.version,
            covered_through: initial.covered_through,
            published_songs,
            pending_songs,
            paused_songs: paused.len(),
            deferred_new,
            pending_dependents,
            complete: opened.remote.complete()
                && pending_dependents == 0
                && ready.is_empty()
                && paused.is_empty()
                && changes.is_empty(),
            remote_version: opened.remote.head.version,
            mode: opened.remote.head.mode,
            confirmed_batches: opened.remote.head.initial_publish.confirmed_batches,
        };
        let _ = evidence;
        Ok(ScopeView {
            status,
            ready,
            paused,
            unreadable,
            deferred_new,
            changes,
            dependents,
        })
    }

    fn count_pending_dependents(opened: &Opened<'_>, initial: &InitialScope) -> usize {
        let mut pending = 0usize;
        for &playlist in opened.manifest.playlists.keys() {
            if opened
                .catalog
                .get(ObjectKey::uuid(Kind::Playlist, playlist))
                .is_none()
            {
                pending += 1;
            }
        }
        for (&song, favorite) in &opened.manifest.favorites {
            if !initial.items.contains_key(&song) {
                continue;
            }
            if initial
                .exceptions
                .get(&song)
                .is_some_and(|e| matches!(e, InitialException::Deleted { .. }))
                || opened
                    .catalog
                    .get(ObjectKey::uuid(Kind::Favorite, song))
                    .is_none()
            {
                let _ = favorite;
                pending += 1;
            }
        }
        for song in opened.manifest.overrides.keys() {
            if !initial.items.contains_key(song) {
                continue;
            }
            if initial
                .exceptions
                .get(song)
                .is_some_and(|e| matches!(e, InitialException::Deleted { .. }))
                || opened
                    .catalog
                    .get(ObjectKey::uuid(Kind::Overlay, *song))
                    .is_none()
            {
                pending += 1;
            }
        }
        for member in opened.manifest.members.values() {
            if !initial.items.contains_key(&member.song_uuid) {
                continue;
            }
            let blocked = initial
                .exceptions
                .get(&member.song_uuid)
                .is_some_and(|e| matches!(e, InitialException::Deleted { .. }));
            if blocked
                || opened
                    .catalog
                    .get(ObjectKey::uuid(Kind::Member, member.item_uuid))
                    .is_none()
                || opened
                    .catalog
                    .get(ObjectKey::uuid(Kind::Playlist, member.playlist_uuid))
                    .is_none()
            {
                pending += 1;
            }
        }
        pending
    }

    pub(super) fn dependencies_complete(opened: &Opened<'_>) -> Result<bool, JoinError> {
        let initial = opened
            .recovery
            .initial
            .as_ref()
            .ok_or_else(|| JoinError::Invalid("initial scope is missing".into()))?;
        Ok(Self::count_pending_dependents(opened, initial) == 0)
    }
}

fn audio_for_item(item: InitialItem, opened: &Opened<'_>, local: Uuid) -> Option<Audio> {
    item.byte_len
        .map(|byte_len| Audio {
            digest: item.digest,
            byte_len,
        })
        .or_else(|| {
            opened
                .manifest
                .verified_audio(local)
                .filter(|audio| audio.digest == item.digest)
        })
}

fn dependent_song(manifest: &LocalManifest, key: LocalKey) -> Uuid {
    match key.kind {
        RecordKind::PlaylistItem => manifest
            .members
            .get(&key.id)
            .map_or(key.id, |member| member.song_uuid),
        _ => key.id,
    }
}

fn apply_scope_change(initial: &mut InitialScope, change: &ScopeChange) {
    match change {
        ScopeChange::Replaced {
            local,
            old,
            new,
            published,
        } => {
            if *published {
                initial.exceptions.insert(
                    *local,
                    InitialException::Published {
                        audio: item_from_audio(*old),
                    },
                );
            } else {
                initial.items.insert(
                    *local,
                    InitialItem {
                        digest: new.digest,
                        byte_len: Some(new.byte_len),
                    },
                );
                initial.exceptions.insert(
                    *local,
                    InitialException::Replaced {
                        old: item_from_audio(*old),
                        new: item_from_audio(*new),
                    },
                );
            }
        }
        ScopeChange::Deleted {
            local,
            audio,
            published,
        } => {
            if *published {
                initial.exceptions.insert(
                    *local,
                    InitialException::Published {
                        audio: item_from_audio(*audio),
                    },
                );
            } else {
                initial.exceptions.insert(
                    *local,
                    InitialException::Deleted {
                        audio: item_from_audio(*audio),
                    },
                );
            }
        }
    }
}

const fn item_from_audio(audio: Audio) -> InitialItem {
    InitialItem {
        digest: audio.digest,
        byte_len: Some(audio.byte_len),
    }
}
