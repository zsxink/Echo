//! Read-only referential-integrity diagnostics for portable records.

use std::collections::{BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::library::durability::record_materialized_relative;
use crate::domain::library::PortableRecord;

/// A record whose required parent object is absent.
#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OrphanedRecord {
    /// A favorite referencing a missing song.
    Favorite {
        /// Missing song UUID.
        song_id: Uuid,
        /// Library-relative materialized record path.
        record_path: String,
    },
    /// Play statistics referencing a missing song.
    PlayStats {
        /// Missing song UUID.
        song_id: Uuid,
        /// Library-relative materialized record path.
        record_path: String,
    },
    /// A playlist member referencing a missing playlist.
    PlaylistItem {
        /// Stable member UUID.
        item_id: Uuid,
        /// Missing playlist UUID.
        playlist_id: Uuid,
        /// Library-relative materialized record path.
        record_path: String,
    },
}

/// Inventory and orphan references found during one read-only pass.
#[derive(Debug, Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct OrphanDetectionReport {
    /// Number of song records inspected.
    pub songs: usize,
    /// Number of playlist records inspected.
    pub playlists: usize,
    /// Number of favorite records inspected.
    pub favorites: usize,
    /// Number of play-statistics records inspected.
    pub play_stats: usize,
    /// Number of playlist-item records inspected.
    pub playlist_items: usize,
    /// Missing references, sorted deterministically for reporting.
    pub orphans: Vec<OrphanedRecord>,
}

impl OrphanDetectionReport {
    /// Whether the scan found any missing references.
    #[must_use]
    pub const fn has_orphans(&self) -> bool {
        !self.orphans.is_empty()
    }
}

fn relative_path(record: &PortableRecord) -> String {
    record_materialized_relative(record.kind(), record.object_uuid(), None)
}

/// Detect orphan records without touching the filesystem.
#[must_use]
pub fn detect_orphans<'a>(
    records: impl IntoIterator<Item = &'a PortableRecord>,
) -> OrphanDetectionReport {
    let records: Vec<&PortableRecord> = records.into_iter().collect();
    let mut report = OrphanDetectionReport::default();
    let mut songs = HashSet::new();
    let mut playlists = HashSet::new();
    for record in &records {
        match record {
            PortableRecord::Song(song) => {
                report.songs += 1;
                songs.insert(song.song_uuid);
            }
            PortableRecord::Playlist(playlist) => {
                report.playlists += 1;
                playlists.insert(playlist.playlist_uuid);
            }
            _ => {}
        }
    }
    let mut orphans = BTreeSet::new();
    for record in records {
        match record {
            PortableRecord::Favorite(favorite) => {
                report.favorites += 1;
                if !songs.contains(&favorite.song_uuid) {
                    orphans.insert(OrphanedRecord::Favorite {
                        song_id: favorite.song_uuid,
                        record_path: relative_path(record),
                    });
                }
            }
            PortableRecord::PlayStats(stats) => {
                report.play_stats += 1;
                if !songs.contains(&stats.song_uuid) {
                    orphans.insert(OrphanedRecord::PlayStats {
                        song_id: stats.song_uuid,
                        record_path: relative_path(record),
                    });
                }
            }
            PortableRecord::PlaylistItem(item) => {
                report.playlist_items += 1;
                if !playlists.contains(&item.playlist_uuid) {
                    orphans.insert(OrphanedRecord::PlaylistItem {
                        item_id: item.item_uuid,
                        playlist_id: item.playlist_uuid,
                        record_path: relative_path(record),
                    });
                }
            }
            _ => {}
        }
    }
    report.orphans = orphans.into_iter().collect();
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ids::Revision;
    use crate::domain::library::{
        DeviceId, FavoriteRecord, HybridLogicalClock, PlayStatsRecord, PlaylistItemRecord,
        PortableRecord, SongRecord,
    };
    use std::collections::BTreeMap;

    fn device() -> DeviceId {
        DeviceId::from_uuid(Uuid::from_u128(100))
    }

    fn favorite(song_uuid: Uuid) -> PortableRecord {
        PortableRecord::Favorite(FavoriteRecord {
            song_uuid,
            revision: Revision::INITIAL,
            updated_by_device_id: device(),
            hlc: HybridLogicalClock::new(1_700_000_000, 0),
            is_favorite: true,
            favorited_at: None,
        })
    }

    fn play_stats(song_uuid: Uuid) -> PortableRecord {
        PortableRecord::PlayStats(PlayStatsRecord {
            song_uuid,
            revision: Revision::INITIAL,
            updated_by_device_id: device(),
            hlc: HybridLogicalClock::new(1_700_000_000, 0),
            by_device: BTreeMap::new(),
        })
    }

    fn item(item_uuid: Uuid, playlist_uuid: Uuid) -> PortableRecord {
        PortableRecord::PlaylistItem(PlaylistItemRecord {
            item_uuid,
            revision: Revision::INITIAL,
            updated_by_device_id: device(),
            hlc: HybridLogicalClock::new(1_700_000_000, 0),
            playlist_uuid,
            song_uuid: Uuid::from_u128(1),
            position: 0,
            added_at: Some(1),
        })
    }

    fn song(song_uuid: Uuid) -> PortableRecord {
        PortableRecord::Song(SongRecord {
            song_uuid,
            revision: Revision::INITIAL,
            updated_by_device_id: device(),
            hlc: HybridLogicalClock::new(1_700_000_000, 0),
            media_path: crate::domain::library::LibraryRelativePath::new("media/song.flac")
                .unwrap(),
            content_hash: "hash".to_owned(),
            added_at: 1,
            title: None,
            artist: None,
            album: None,
        })
    }

    #[test]
    fn detect_orphans_reports_missing_parents_with_relative_paths() {
        let existing = Uuid::from_u128(1);
        let missing_song = Uuid::from_u128(2);
        let missing_playlist = Uuid::from_u128(3);
        let records = [
            song(existing),
            favorite(existing),
            favorite(missing_song),
            play_stats(missing_song),
            item(Uuid::from_u128(4), missing_playlist),
        ];
        let report = detect_orphans(records.iter());
        assert_eq!(report.songs, 1);
        assert_eq!(report.favorites, 2);
        assert_eq!(report.play_stats, 1);
        assert_eq!(report.playlist_items, 1);
        assert_eq!(report.orphans.len(), 3);
        for orphan in &report.orphans {
            let path = match orphan {
                OrphanedRecord::Favorite { record_path, .. }
                | OrphanedRecord::PlayStats { record_path, .. }
                | OrphanedRecord::PlaylistItem { record_path, .. } => record_path,
            };
            assert!(path.starts_with("echo/records/"));
            assert!(!path.contains('\\'));
            assert!(!path.starts_with('/'));
        }
        let repeated = detect_orphans(records.iter());
        assert_eq!(report, repeated);
        assert_eq!(
            report.orphans,
            report
                .orphans
                .iter()
                .cloned()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn detect_orphans_ignores_tombstones_for_parent_counts() {
        let records = [item(Uuid::from_u128(1), Uuid::from_u128(2))];
        let report = detect_orphans(records.iter());
        assert_eq!(report.playlist_items, 1);
        assert_eq!(report.orphans.len(), 1);
    }
}
