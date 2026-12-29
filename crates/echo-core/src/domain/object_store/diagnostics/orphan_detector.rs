//! Read-only referential-integrity diagnostics for portable records.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::library::{PortableRecord, PortableRecordDocument, RecordKind};
use crate::error::Error;

/// A record whose required parent object is absent.
#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OrphanedRecord {
    /// A favorite referencing a missing song.
    Favorite {
        /// Missing song UUID.
        song_id: Uuid,
        /// Record path relative to the storage root.
        record_path: PathBuf,
    },
    /// Play statistics referencing a missing song.
    PlayStats {
        /// Missing song UUID.
        song_id: Uuid,
        /// Record path relative to the storage root.
        record_path: PathBuf,
    },
    /// A playlist member referencing a missing playlist.
    PlaylistItem {
        /// Stable member UUID.
        item_id: Uuid,
        /// Missing playlist UUID.
        playlist_id: Uuid,
        /// Record path relative to the storage root.
        record_path: PathBuf,
    },
}

/// Inventory and orphan references found during one read-only scan.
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

/// Detects orphan records without modifying the library.
pub struct OrphanDetector<'a> {
    storage_root: &'a Path,
}

struct References<'a> {
    songs: &'a HashSet<Uuid>,
    playlists: &'a HashSet<Uuid>,
}

impl<'a> OrphanDetector<'a> {
    /// Create a detector rooted at the directory containing `records/`.
    #[must_use]
    pub const fn new(storage_root: &'a Path) -> Self {
        Self { storage_root }
    }

    /// Scan favorites, play statistics and playlist items for missing parents.
    ///
    /// # Errors
    ///
    /// Returns an error when a record cannot be read or when the file directory
    /// does not match its record kind.
    pub fn detect(&self) -> Result<OrphanDetectionReport, Error> {
        let mut report = OrphanDetectionReport::default();
        let mut songs = HashSet::new();
        let mut playlists = HashSet::new();
        Self::scan_ids(
            &self.records_dir(RecordKind::Song),
            RecordKind::Song,
            &mut songs,
            &mut report.songs,
        )?;
        Self::scan_ids(
            &self.records_dir(RecordKind::Playlist),
            RecordKind::Playlist,
            &mut playlists,
            &mut report.playlists,
        )?;

        let references = References {
            songs: &songs,
            playlists: &playlists,
        };
        self.scan_orphans(
            &self.records_dir(RecordKind::Favorite),
            RecordKind::Favorite,
            &references,
            &mut report.favorites,
            &mut report.orphans,
        )?;
        self.scan_orphans(
            &self.records_dir(RecordKind::PlayStats),
            RecordKind::PlayStats,
            &references,
            &mut report.play_stats,
            &mut report.orphans,
        )?;
        self.scan_orphans(
            &self.records_dir(RecordKind::PlaylistItem),
            RecordKind::PlaylistItem,
            &references,
            &mut report.playlist_items,
            &mut report.orphans,
        )?;
        report.orphans.sort();
        Ok(report)
    }

    fn records_dir(&self, kind: RecordKind) -> PathBuf {
        self.storage_root.join("records").join(kind.dir_name())
    }

    fn scan_ids(
        dir: &Path,
        expected: RecordKind,
        ids: &mut HashSet<Uuid>,
        total: &mut usize,
    ) -> Result<(), Error> {
        if !directory_present(dir)? {
            return Ok(());
        }
        let entries = fs::read_dir(dir)
            .map_err(|error| Error::io("read orphan-detection directory", error, dir))?;
        for entry in entries {
            let entry =
                entry.map_err(|error| Error::io("read orphan-detection entry", error, dir))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|error| Error::io("read orphan-detection file type", error, &path))?;
            if file_type.is_dir() {
                Self::scan_ids(&path, expected, ids, total)?;
            } else if file_type.is_file() && is_json_file(&path) {
                *total += 1;
                let document = read_document(&path, expected)?;
                let id = match (expected, document.record()) {
                    (RecordKind::Song, PortableRecord::Song(record)) => record.song_uuid,
                    (RecordKind::Playlist, PortableRecord::Playlist(record)) => {
                        record.playlist_uuid
                    }
                    _ => {
                        return Err(Error::invariant(
                            "orphan detection received an unsupported parent kind",
                        ));
                    }
                };
                ids.insert(id);
            }
        }
        Ok(())
    }

    fn scan_orphans(
        &self,
        dir: &Path,
        expected: RecordKind,
        references: &References<'_>,
        total: &mut usize,
        orphans: &mut Vec<OrphanedRecord>,
    ) -> Result<(), Error> {
        if !directory_present(dir)? {
            return Ok(());
        }
        let entries = fs::read_dir(dir)
            .map_err(|error| Error::io("read orphan-detection directory", error, dir))?;
        for entry in entries {
            let entry =
                entry.map_err(|error| Error::io("read orphan-detection entry", error, dir))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|error| Error::io("read orphan-detection file type", error, &path))?;
            if file_type.is_dir() {
                self.scan_orphans(&path, expected, references, total, orphans)?;
            } else if file_type.is_file() && is_json_file(&path) {
                *total += 1;
                let document = read_document(&path, expected)?;
                let record_path = self.relative_record_path(&path);
                let orphan = match (expected, document.record()) {
                    (RecordKind::Favorite, PortableRecord::Favorite(record))
                        if !references.songs.contains(&record.song_uuid) =>
                    {
                        Some(OrphanedRecord::Favorite {
                            song_id: record.song_uuid,
                            record_path,
                        })
                    }
                    (RecordKind::PlayStats, PortableRecord::PlayStats(record))
                        if !references.songs.contains(&record.song_uuid) =>
                    {
                        Some(OrphanedRecord::PlayStats {
                            song_id: record.song_uuid,
                            record_path,
                        })
                    }
                    (RecordKind::PlaylistItem, PortableRecord::PlaylistItem(record))
                        if !references.playlists.contains(&record.playlist_uuid) =>
                    {
                        Some(OrphanedRecord::PlaylistItem {
                            item_id: record.item_uuid,
                            playlist_id: record.playlist_uuid,
                            record_path,
                        })
                    }
                    _ => None,
                };
                if let Some(orphan) = orphan {
                    orphans.push(orphan);
                }
            }
        }
        Ok(())
    }

    fn relative_record_path(&self, path: &Path) -> PathBuf {
        path.strip_prefix(self.storage_root)
            .map_or_else(|_| path.to_path_buf(), Path::to_path_buf)
    }
}

fn directory_present(dir: &Path) -> Result<bool, Error> {
    match fs::symlink_metadata(dir) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(true),
        Ok(_) => Err(Error::invariant(
            "orphan-detection record directory is not a real directory",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(Error::io("inspect orphan-detection directory", error, dir)),
    }
}

fn is_json_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension == "json")
}

fn read_document(path: &Path, expected: RecordKind) -> Result<PortableRecordDocument, Error> {
    let content = fs::read_to_string(path)
        .map_err(|error| Error::io("read orphan-detection record", error, path))?;
    let document: PortableRecordDocument =
        serde_json::from_str(&content).map_err(|source| Error::Storage {
            what: format!("{expected} record parse"),
            source: Box::new(source),
        })?;
    if document.record().kind() != expected {
        return Err(Error::invariant(format!(
            "{expected} directory contains {} record",
            document.record().kind()
        )));
    }
    Ok(document)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::domain::ids::Revision;
    use crate::domain::library::{
        DeviceId, FavoriteRecord, HybridLogicalClock, LibraryRelativePath, PlayStatsRecord,
        PlaylistItemRecord, PlaylistRecord, PortableRecordEnvelope, SongRecord,
    };

    const HLC: HybridLogicalClock = HybridLogicalClock::new(1_700_000_000, 0);

    fn device() -> DeviceId {
        DeviceId::from_uuid(Uuid::from_u128(100))
    }

    fn song(song_uuid: Uuid) -> PortableRecord {
        PortableRecord::Song(SongRecord {
            song_uuid,
            revision: Revision::INITIAL,
            updated_by_device_id: device(),
            hlc: HLC,
            media_path: LibraryRelativePath::new("media/song.flac").unwrap(),
            content_hash: "hash".to_owned(),
            added_at: 1,
            title: None,
            artist: None,
            album: None,
        })
    }

    fn playlist(playlist_uuid: Uuid) -> PortableRecord {
        PortableRecord::Playlist(PlaylistRecord {
            playlist_uuid,
            revision: Revision::INITIAL,
            updated_by_device_id: device(),
            hlc: HLC,
            display_name: "Playlist".to_owned(),
            created_at: None,
            cover_asset: None,
        })
    }

    fn favorite(song_uuid: Uuid) -> PortableRecord {
        PortableRecord::Favorite(FavoriteRecord {
            song_uuid,
            revision: Revision::INITIAL,
            updated_by_device_id: device(),
            hlc: HLC,
            is_favorite: true,
            favorited_at: None,
        })
    }

    fn play_stats(song_uuid: Uuid) -> PortableRecord {
        PortableRecord::PlayStats(PlayStatsRecord {
            song_uuid,
            revision: Revision::INITIAL,
            updated_by_device_id: device(),
            hlc: HLC,
            by_device: BTreeMap::new(),
        })
    }

    fn playlist_item(item_uuid: Uuid, playlist_uuid: Uuid) -> PortableRecord {
        PortableRecord::PlaylistItem(PlaylistItemRecord {
            item_uuid,
            revision: Revision::INITIAL,
            updated_by_device_id: device(),
            hlc: HLC,
            playlist_uuid,
            song_uuid: Uuid::from_u128(1),
            position: 0,
            added_at: Some(1),
        })
    }

    fn write_record(
        root: &Path,
        kind: RecordKind,
        file_name: &str,
        record: PortableRecord,
        envelope: bool,
    ) {
        let directory = root.join("records").join(kind.dir_name()).join("ab");
        fs::create_dir_all(&directory).unwrap();
        let document = if envelope {
            PortableRecordDocument::V2(PortableRecordEnvelope::new(record, None).unwrap())
        } else {
            PortableRecordDocument::V1(record)
        };
        fs::write(
            directory.join(format!("{file_name}.json")),
            serde_json::to_vec(&document).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn detects_missing_parent_records_from_typed_references() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let song_id = Uuid::from_u128(1);
        let playlist_id = Uuid::from_u128(2);
        let missing_song = Uuid::from_u128(3);
        let missing_playlist = Uuid::from_u128(4);
        let item_id = Uuid::from_u128(5);
        write_record(root, RecordKind::Song, "song", song(song_id), false);
        write_record(
            root,
            RecordKind::Playlist,
            "playlist",
            playlist(playlist_id),
            true,
        );
        write_record(
            root,
            RecordKind::Favorite,
            "unrelated-file-name",
            favorite(song_id),
            false,
        );
        write_record(
            root,
            RecordKind::Favorite,
            "orphan-favorite",
            favorite(missing_song),
            true,
        );
        write_record(
            root,
            RecordKind::PlayStats,
            "stats",
            play_stats(song_id),
            false,
        );
        write_record(
            root,
            RecordKind::PlayStats,
            "orphan-stats",
            play_stats(missing_song),
            true,
        );
        write_record(
            root,
            RecordKind::PlaylistItem,
            "member",
            playlist_item(Uuid::from_u128(6), playlist_id),
            false,
        );
        write_record(
            root,
            RecordKind::PlaylistItem,
            "orphan-member",
            playlist_item(item_id, missing_playlist),
            true,
        );

        let report = OrphanDetector::new(root).detect().unwrap();

        assert_eq!(report.songs, 1);
        assert_eq!(report.playlists, 1);
        assert_eq!(report.favorites, 2);
        assert_eq!(report.play_stats, 2);
        assert_eq!(report.playlist_items, 2);
        assert_eq!(report.orphans.len(), 3);
        assert!(matches!(
            &report.orphans[0],
            OrphanedRecord::Favorite { song_id, record_path }
                if *song_id == missing_song && !record_path.is_absolute()
        ));
        assert!(matches!(
            &report.orphans[1],
            OrphanedRecord::PlayStats { song_id, .. } if *song_id == missing_song
        ));
        assert!(matches!(
            &report.orphans[2],
            OrphanedRecord::PlaylistItem { item_id: found, playlist_id, .. }
                if *found == item_id && *playlist_id == missing_playlist
        ));
    }

    #[test]
    fn malformed_records_fail_instead_of_becoming_false_orphans() {
        let directory = tempfile::tempdir().unwrap();
        let favorites = directory.path().join("records/favorites/ab");
        fs::create_dir_all(&favorites).unwrap();
        fs::write(favorites.join("broken.json"), "{not-json").unwrap();

        let result = OrphanDetector::new(directory.path()).detect();

        assert!(matches!(result, Err(Error::Storage { .. })));
    }

    #[test]
    fn missing_record_directories_produce_an_empty_report() {
        let directory = tempfile::tempdir().unwrap();

        let report = OrphanDetector::new(directory.path()).detect().unwrap();

        assert_eq!(report, OrphanDetectionReport::default());
        assert!(!report.has_orphans());
    }
}
