//! Rebuild the local comparison view from verified directory replay and
//! caller-supplied trusted evidence. No media bytes or SQL rows are consulted.
use super::JoinError;
use crate::application::object_store::identity::Evidence;
use crate::domain::library::durability::{LibraryReplay, StateKind};
use crate::domain::library::{
    FavoriteRecord, OverrideRecord, PlayStatsRecord, PlaylistItemRecord, PlaylistRecord,
    PortableRecord, RecordKind, SongRecord, TombstoneRecord,
};
use crate::domain::object_store::identity::Audio;
use crate::domain::object_store::journal::{Body, Fact, LocalKey, Scope};
use crate::domain::object_store::Digest;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvidenceState {
    Verified,
    Uncertain,
    Missing,
}

#[derive(Clone, Debug)]
pub struct LocalSong {
    pub record: SongRecord,
    pub digest: Digest,
    pub audio: Option<Audio>,
    pub evidence: EvidenceState,
}

#[derive(Clone, Debug)]
pub struct LocalManifest {
    pub songs: BTreeMap<Uuid, LocalSong>,
    pub deleted_songs: BTreeSet<Uuid>,
    pub favorites: BTreeMap<Uuid, FavoriteRecord>,
    pub playlists: BTreeMap<Uuid, PlaylistRecord>,
    pub members: BTreeMap<Uuid, PlaylistItemRecord>,
    pub overrides: BTreeMap<Uuid, OverrideRecord>,
    pub stats: BTreeMap<Uuid, PlayStatsRecord>,
    pub tombstones: BTreeMap<(RecordKind, Uuid), TombstoneRecord>,
}

fn invalid(message: impl Into<String>) -> JoinError {
    JoinError::Invalid(message.into())
}

impl LocalManifest {
    /// Rebuild the local comparison view from the durable replay and trusted
    /// evidence. Explicit restore records supersede an older local tombstone.
    ///
    /// # Errors
    /// Reports corrupt record ordering, missing evidence or an invalid replay.
    pub fn read(replay: &LibraryReplay, evidence: &Evidence) -> Result<Self, JoinError> {
        let mut manifest = Self {
            songs: BTreeMap::new(),
            deleted_songs: BTreeSet::new(),
            favorites: BTreeMap::new(),
            playlists: BTreeMap::new(),
            members: BTreeMap::new(),
            overrides: BTreeMap::new(),
            stats: BTreeMap::new(),
            tombstones: BTreeMap::new(),
        };
        if let Some(checkpoint) = &replay.checkpoint {
            for envelope in &checkpoint.records {
                manifest.apply(envelope.record())?;
            }
        }
        for commit in &replay.commits {
            for envelope in &commit.batch.records {
                manifest.apply(envelope.record())?;
            }
        }
        manifest.attach_evidence(evidence)?;
        Ok(manifest)
    }

    fn apply(&mut self, record: &PortableRecord) -> Result<(), JoinError> {
        match record {
            PortableRecord::Song(song) => {
                if self.deleted_songs.contains(&song.song_uuid) {
                    let tombstone = self.tombstones.get(&(RecordKind::Song, song.song_uuid));
                    if tombstone.is_none_or(|tombstone| song.revision <= tombstone.revision) {
                        return Err(invalid("local song reappeared after tombstone"));
                    }
                    self.deleted_songs.remove(&song.song_uuid);
                }
                let digest: Digest = song
                    .content_hash
                    .parse()
                    .map_err(|_| invalid("local song content hash is invalid"))?;
                self.songs.insert(
                    song.song_uuid,
                    LocalSong {
                        record: song.clone(),
                        digest,
                        audio: None,
                        evidence: EvidenceState::Missing,
                    },
                );
            }
            PortableRecord::Tombstone(tombstone) => {
                self.tombstones.insert(
                    (tombstone.deleted_kind, tombstone.object_uuid),
                    tombstone.clone(),
                );
                match tombstone.deleted_kind {
                    RecordKind::Song => {
                        self.songs.remove(&tombstone.object_uuid);
                        self.deleted_songs.insert(tombstone.object_uuid);
                    }
                    RecordKind::Favorite => {
                        self.favorites.remove(&tombstone.object_uuid);
                    }
                    RecordKind::Playlist => {
                        self.playlists.remove(&tombstone.object_uuid);
                    }
                    RecordKind::PlaylistItem => {
                        self.members.remove(&tombstone.object_uuid);
                    }
                    RecordKind::Override => {
                        self.overrides.remove(&tombstone.object_uuid);
                    }
                    RecordKind::PlayStats => {
                        self.stats.remove(&tombstone.object_uuid);
                    }
                    RecordKind::Tombstone => return Err(invalid("tombstone targets tombstone")),
                }
            }
            PortableRecord::Favorite(record) => {
                self.favorites.insert(record.song_uuid, record.clone());
            }
            PortableRecord::Playlist(record) => {
                self.playlists.insert(record.playlist_uuid, record.clone());
            }
            PortableRecord::PlaylistItem(record) => {
                self.members.insert(record.item_uuid, record.clone());
            }
            PortableRecord::Override(record) => {
                self.overrides.insert(record.song_uuid, record.clone());
            }
            PortableRecord::PlayStats(record) => {
                self.stats.insert(record.song_uuid, record.clone());
            }
        }
        Ok(())
    }

    fn attach_evidence(&mut self, evidence: &Evidence) -> Result<(), JoinError> {
        let mut lengths: BTreeMap<Digest, u64> = BTreeMap::new();
        for (&id, audio) in &evidence.verified {
            let Some(song) = self.songs.get(&id) else {
                return Err(invalid("verified evidence names an absent local song"));
            };
            if audio.byte_len == 0
                || audio.digest != song.digest
                || lengths
                    .insert(audio.digest, audio.byte_len)
                    .is_some_and(|length| length != audio.byte_len)
            {
                return Err(invalid("verified evidence contradicts local song"));
            }
        }
        for (id, song) in &mut self.songs {
            if evidence.uncertain.contains(id) {
                song.evidence = EvidenceState::Uncertain;
                song.audio = None;
            } else if let Some(audio) = evidence.verified.get(id) {
                song.audio = Some(*audio);
                song.evidence = EvidenceState::Verified;
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn verified_audio(&self, id: Uuid) -> Option<Audio> {
        self.songs.get(&id).and_then(|song| song.audio)
    }

    #[must_use]
    pub fn dependents_of_song(&self, song: Uuid) -> Vec<LocalKey> {
        let mut out = Vec::new();
        if self.favorites.contains_key(&song) {
            out.push(LocalKey {
                kind: RecordKind::Favorite,
                id: song,
            });
        }
        if self.overrides.contains_key(&song) {
            out.push(LocalKey {
                kind: RecordKind::Override,
                id: song,
            });
        }
        if self.stats.contains_key(&song) {
            out.push(LocalKey {
                kind: RecordKind::PlayStats,
                id: song,
            });
        }
        for member in self.members.values() {
            if member.song_uuid == song {
                out.push(LocalKey {
                    kind: RecordKind::PlaylistItem,
                    id: member.item_uuid,
                });
            }
        }
        out
    }

    #[must_use]
    pub fn dependents_of_songs(&self, songs: &BTreeSet<Uuid>) -> Vec<LocalKey> {
        let mut out = BTreeSet::new();
        for song in songs {
            out.extend(self.dependents_of_song(*song));
        }
        out.into_iter().collect()
    }
}

/// The active binding's scope, independent of writer ownership. Preview is
/// read-only; confirm separately proves installation ownership.
///
/// # Errors
/// Returns [`JoinError`] when a stored binding fact cannot be decoded or has
/// an unexpected body.
pub fn active_scope(replay: &LibraryReplay) -> Result<Option<Scope>, JoinError> {
    let mut active = None;
    for state in replay.states().filter(|s| s.kind == StateKind::ObjectStore) {
        if crate::domain::object_store::journal::fact_name(&state.payload).as_deref()
            != Some("binding")
        {
            continue;
        }
        let fact = Fact::decode(state)?;
        let Body::Binding { enabled } = fact.body else {
            return Err(invalid("binding fact has another body"));
        };
        active = enabled.then_some(fact.scope);
    }
    Ok(active)
}
