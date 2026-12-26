//! Duplicate playlist-name conflict listing and rename resolution.

use super::super::backend::{ObjectStoreSyncContext, ObjectStoreSyncError};
use super::errors::{map_incremental_error, map_join_error, map_store_error};
use super::support::completed;
use super::CoreBackend;
use crate::ipc::object_store_sync::{
    ObjectStorePlaylistConflictDto, ObjectStorePlaylistConflictsDto,
    ObjectStorePlaylistRenameRequest, ObjectStorePlaylistResolveDto,
};
use echo_core::application::object_store::incremental::Incremental;
use echo_core::application::object_store::join::LocalManifest;
use echo_core::application::object_store::Catalog;
use echo_core::domain::object_store::Record;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

impl CoreBackend {
    pub(super) fn playlist_conflicts(
        &self,
        context: &ObjectStoreSyncContext<'_>,
    ) -> Result<ObjectStorePlaylistConflictsDto, ObjectStoreSyncError> {
        let root = context.root;
        let (scope, replay) = self.binding(root)?;
        let installation = Self::installation_for_binding(root, scope, context.vault)?;
        let round = self.round_context(root, scope.local, scope);
        let session = self.connect_read(context, &round)?;
        let evidence = self.evidence(root, &replay)?;
        let manifest = LocalManifest::read(&replay, &evidence).map_err(map_join_error)?;
        let (journal, pass) =
            self.open_incremental(root, scope, installation, session.version.as_ref())?;
        let _ = journal;
        let catalog = Catalog::load(session.version.as_ref()).map_err(map_store_error)?;
        let mut member_counts: BTreeMap<Uuid, usize> = BTreeMap::new();
        for record in catalog.records() {
            if let Record::Member { playlist_id, .. } = record {
                *member_counts.entry(*playlist_id).or_default() += 1;
            }
        }
        let conflicts = playlist_conflicts_dto(&pass, &manifest, &catalog, &member_counts);
        Ok(ObjectStorePlaylistConflictsDto {
            conflicts,
            message_key: "objectStoreSync.playlist.ready".into(),
        })
    }

    pub(super) fn rename_playlist(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        request: ObjectStorePlaylistRenameRequest,
    ) -> Result<ObjectStorePlaylistResolveDto, ObjectStoreSyncError> {
        let playlist_id =
            Uuid::parse_str(&request.playlist_id).map_err(|_| ObjectStoreSyncError::Invalid {
                field: "playlistId",
            })?;
        echo_core::domain::text::validate_playlist_name(&request.name)
            .map_err(|_| ObjectStoreSyncError::Invalid { field: "name" })?;
        let root = context.root;
        let (scope, _replay) = self.binding(root)?;
        let installation = Self::installation_for_binding(root, scope, context.vault)?;
        let round = self.round_context(root, scope.local, scope);
        let session = self.connect_read(context, &round)?;
        let (journal, mut pass) =
            self.open_incremental(root, scope, installation, session.version.as_ref())?;
        pass.resolve_playlist_name(
            &journal,
            session.version.as_ref(),
            playlist_id,
            &request.name,
        )
        .map_err(map_incremental_error)?;
        let fresh =
            Incremental::open(&journal, session.version.as_ref()).map_err(map_incremental_error)?;
        let remaining = fresh
            .state()
            .playlists
            .values()
            .filter(|view| view.waiting.is_some())
            .count();
        Ok(ObjectStorePlaylistResolveDto {
            outcome: completed("objectStoreSync.playlist.renamed"),
            playlist_id: request.playlist_id,
            applied_name: Some(request.name.trim().to_owned()),
            remaining,
        })
    }
}

fn playlist_conflicts_dto(
    pass: &Incremental,
    manifest: &LocalManifest,
    catalog: &Catalog,
    member_counts: &BTreeMap<Uuid, usize>,
) -> Vec<ObjectStorePlaylistConflictDto> {
    let mut conflicts = Vec::new();
    for (&playlist_id, view) in &pass.state().playlists {
        let Some(waiting) = &view.waiting else {
            continue;
        };
        let waiting_key = echo_core::domain::text::playlist_name_key(&waiting.display_name);
        let local = manifest.playlists.values().find(|playlist| {
            playlist.playlist_uuid != waiting.playlist_uuid
                && echo_core::domain::text::playlist_name_key(&playlist.display_name) == waiting_key
        });
        let mut occupied = BTreeSet::new();
        for record in catalog.records() {
            if let Record::Playlist {
                playlist_id: id,
                name,
                ..
            } = record
            {
                if *id != waiting.playlist_uuid {
                    occupied.insert(echo_core::domain::text::playlist_name_key(name));
                }
            }
        }
        for playlist in manifest.playlists.values() {
            if playlist.playlist_uuid != waiting.playlist_uuid {
                occupied.insert(echo_core::domain::text::playlist_name_key(
                    &playlist.display_name,
                ));
            }
        }
        let suggested_name = suggest_playlist_name(&waiting.display_name, &occupied);
        conflicts.push(ObjectStorePlaylistConflictDto {
            playlist_id: waiting.playlist_uuid.to_string(),
            waiting_name: waiting.display_name.clone(),
            waiting_created_at: waiting.created_at,
            waiting_cover_digest: waiting
                .cover_asset
                .as_ref()
                .map(|asset| asset.content_hash.clone()),
            local_name: local.map(|playlist| playlist.display_name.clone()),
            local_playlist_id: local.map(|playlist| playlist.playlist_uuid.to_string()),
            local_created_at: local.and_then(|playlist| playlist.created_at),
            local_cover_digest: local
                .and_then(|playlist| playlist.cover_asset.as_ref())
                .map(|asset| asset.content_hash.clone()),
            waiting_member_count: member_counts.get(&playlist_id).copied().unwrap_or(0),
            deferred_member_count: view.deferred.len(),
            hidden_member_count: view.hidden.len(),
            reason: "duplicate_name".into(),
            message_key: "objectStoreSync.playlist.duplicate".into(),
            suggested_name,
        });
    }
    conflicts
}

fn suggest_playlist_name(base: &str, occupied: &BTreeSet<String>) -> Option<String> {
    let base = base.trim();
    for index in 2..=99u32 {
        let candidate = format!("{base} ({index})");
        if echo_core::domain::text::validate_playlist_name(&candidate).is_ok()
            && !occupied.contains(&echo_core::domain::text::playlist_name_key(&candidate))
        {
            return Some(candidate);
        }
    }
    for index in 1..=99u32 {
        let candidate = format!("Playlist {index}");
        if !occupied.contains(&echo_core::domain::text::playlist_name_key(&candidate)) {
            return Some(candidate);
        }
    }
    None
}
