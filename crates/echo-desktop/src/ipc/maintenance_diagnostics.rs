//! Path-free maintenance diagnostics returned by the desktop IPC boundary.

use std::collections::BTreeMap;
use std::path::Path;

use echo_core::domain::library::RecordKind;
use echo_core::domain::object_store::diagnostics::{
    FormatIssue, HealthReport, OrphanDetectionReport, OrphanedRecord, StorageAnalysisReport,
    StorageUsage,
};
use serde::Serialize;

/// Portable record kinds exposed by the diagnostics contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MaintenanceRecordKindDto {
    Song,
    Favorite,
    Playlist,
    PlaylistItem,
    Override,
    PlayStats,
    Tombstone,
}

impl From<RecordKind> for MaintenanceRecordKindDto {
    fn from(kind: RecordKind) -> Self {
        match kind {
            RecordKind::Song => Self::Song,
            RecordKind::Favorite => Self::Favorite,
            RecordKind::Playlist => Self::Playlist,
            RecordKind::PlaylistItem => Self::PlaylistItem,
            RecordKind::Override => Self::Override,
            RecordKind::PlayStats => Self::PlayStats,
            RecordKind::Tombstone => Self::Tombstone,
        }
    }
}

/// Structural record issue with only a library-relative path.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum MaintenanceFormatIssueDto {
    MalformedRecord {
        expected: MaintenanceRecordKindDto,
        record_path: String,
        error: String,
    },
    RecordKindMismatch {
        expected: MaintenanceRecordKindDto,
        actual: MaintenanceRecordKindDto,
        record_path: String,
    },
    RecordIdentityMismatch {
        record_kind: MaintenanceRecordKindDto,
        record_id: String,
        record_path: String,
    },
}

impl From<&FormatIssue> for MaintenanceFormatIssueDto {
    fn from(issue: &FormatIssue) -> Self {
        match issue {
            FormatIssue::MalformedRecord {
                expected,
                record_path,
                error,
            } => Self::MalformedRecord {
                expected: (*expected).into(),
                record_path: relative_path(record_path),
                error: error.clone(),
            },
            FormatIssue::RecordKindMismatch {
                expected,
                actual,
                record_path,
            } => Self::RecordKindMismatch {
                expected: (*expected).into(),
                actual: (*actual).into(),
                record_path: relative_path(record_path),
            },
            FormatIssue::RecordIdentityMismatch {
                record_kind,
                record_id,
                record_path,
            } => Self::RecordIdentityMismatch {
                record_kind: (*record_kind).into(),
                record_id: record_id.to_string(),
                record_path: relative_path(record_path),
            },
        }
    }
}

/// Orphan record with a typed missing parent reference.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum MaintenanceOrphanedRecordDto {
    Favorite {
        song_id: String,
        record_path: String,
    },
    PlayStats {
        song_id: String,
        record_path: String,
    },
    PlaylistItem {
        item_id: String,
        playlist_id: String,
        record_path: String,
    },
}

impl From<&OrphanedRecord> for MaintenanceOrphanedRecordDto {
    fn from(record: &OrphanedRecord) -> Self {
        match record {
            OrphanedRecord::Favorite {
                song_id,
                record_path,
            } => Self::Favorite {
                song_id: song_id.to_string(),
                record_path: relative_path(record_path),
            },
            OrphanedRecord::PlayStats {
                song_id,
                record_path,
            } => Self::PlayStats {
                song_id: song_id.to_string(),
                record_path: relative_path(record_path),
            },
            OrphanedRecord::PlaylistItem {
                item_id,
                playlist_id,
                record_path,
            } => Self::PlaylistItem {
                item_id: item_id.to_string(),
                playlist_id: playlist_id.to_string(),
                record_path: relative_path(record_path),
            },
        }
    }
}

/// Orphan inventory and findings.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceOrphanDetectionReportDto {
    pub songs: usize,
    pub playlists: usize,
    pub favorites: usize,
    pub play_stats: usize,
    pub playlist_items: usize,
    pub orphans: Vec<MaintenanceOrphanedRecordDto>,
}

impl From<&OrphanDetectionReport> for MaintenanceOrphanDetectionReportDto {
    fn from(report: &OrphanDetectionReport) -> Self {
        Self {
            songs: report.songs,
            playlists: report.playlists,
            favorites: report.favorites,
            play_stats: report.play_stats,
            playlist_items: report.playlist_items,
            orphans: report.orphans.iter().map(Into::into).collect(),
        }
    }
}

/// Health-check results, including whether reference analysis completed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceHealthReportDto {
    pub checked_records: usize,
    pub format_issues: Vec<MaintenanceFormatIssueDto>,
    pub orphan_diagnostics: Option<MaintenanceOrphanDetectionReportDto>,
    pub is_healthy: bool,
}

impl From<&HealthReport> for MaintenanceHealthReportDto {
    fn from(report: &HealthReport) -> Self {
        Self {
            checked_records: report.checked_records,
            format_issues: report.format_issues.iter().map(Into::into).collect(),
            orphan_diagnostics: report.orphan_diagnostics.as_ref().map(Into::into),
            is_healthy: report.is_healthy(),
        }
    }
}

/// File count and byte size for one storage category.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceStorageUsageDto {
    pub file_count: u64,
    pub total_bytes: u64,
}

impl From<StorageUsage> for MaintenanceStorageUsageDto {
    fn from(usage: StorageUsage) -> Self {
        Self {
            file_count: usage.file_count,
            total_bytes: usage.total_bytes,
        }
    }
}

/// Managed storage usage broken down by record kind and maintenance state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceStorageAnalysisReportDto {
    pub records: BTreeMap<MaintenanceRecordKindDto, MaintenanceStorageUsageDto>,
    pub checkpoint_chunks: MaintenanceStorageUsageDto,
    pub pending: MaintenanceStorageUsageDto,
    pub total: MaintenanceStorageUsageDto,
}

impl From<&StorageAnalysisReport> for MaintenanceStorageAnalysisReportDto {
    fn from(report: &StorageAnalysisReport) -> Self {
        Self {
            records: report
                .records
                .iter()
                .map(|(kind, usage)| ((*kind).into(), (*usage).into()))
                .collect(),
            checkpoint_chunks: report.checkpoint_chunks.into(),
            pending: report.pending.into(),
            total: report.total.into(),
        }
    }
}

/// Complete diagnostics response for one still-active logical library.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceDiagnosticsDto {
    pub library_root: String,
    pub health: MaintenanceHealthReportDto,
    pub storage: MaintenanceStorageAnalysisReportDto,
}

fn relative_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Deterministic TypeScript projection appended by the centralized generator.
pub(super) const fn typescript() -> &'static str {
    r"export type MaintenanceRecordKindDto = 'song' | 'favorite' | 'playlist' | 'playlist_item' | 'override' | 'play_stats' | 'tombstone';
export type MaintenanceFormatIssueDto =
  | { readonly kind: 'malformed_record'; readonly expected: MaintenanceRecordKindDto; readonly recordPath: string; readonly error: string }
  | { readonly kind: 'record_kind_mismatch'; readonly expected: MaintenanceRecordKindDto; readonly actual: MaintenanceRecordKindDto; readonly recordPath: string }
  | { readonly kind: 'record_identity_mismatch'; readonly recordKind: MaintenanceRecordKindDto; readonly recordId: string; readonly recordPath: string };
export type MaintenanceOrphanedRecordDto =
  | { readonly kind: 'favorite'; readonly songId: string; readonly recordPath: string }
  | { readonly kind: 'play_stats'; readonly songId: string; readonly recordPath: string }
  | { readonly kind: 'playlist_item'; readonly itemId: string; readonly playlistId: string; readonly recordPath: string };
export interface MaintenanceOrphanDetectionReportDto {
  readonly songs: number;
  readonly playlists: number;
  readonly favorites: number;
  readonly playStats: number;
  readonly playlistItems: number;
  readonly orphans: readonly MaintenanceOrphanedRecordDto[];
}
export interface MaintenanceHealthReportDto {
  readonly checkedRecords: number;
  readonly formatIssues: readonly MaintenanceFormatIssueDto[];
  readonly orphanDiagnostics: MaintenanceOrphanDetectionReportDto | null;
  readonly isHealthy: boolean;
}
export interface MaintenanceStorageUsageDto {
  readonly fileCount: number;
  readonly totalBytes: number;
}
export interface MaintenanceStorageAnalysisReportDto {
  readonly records: Readonly<Record<MaintenanceRecordKindDto, MaintenanceStorageUsageDto>>;
  readonly checkpointChunks: MaintenanceStorageUsageDto;
  readonly pending: MaintenanceStorageUsageDto;
  readonly total: MaintenanceStorageUsageDto;
}
export interface MaintenanceDiagnosticsDto {
  readonly libraryRoot: string;
  readonly health: MaintenanceHealthReportDto;
  readonly storage: MaintenanceStorageAnalysisReportDto;
}
"
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn issue_dtos_use_camel_case_and_relative_paths() {
        let record_id = Uuid::from_u128(1);
        let issue = FormatIssue::RecordIdentityMismatch {
            record_kind: RecordKind::Favorite,
            record_id,
            record_path: PathBuf::from("records/favorites/ab/favorite.json"),
        };
        let value = serde_json::to_value(MaintenanceFormatIssueDto::from(&issue)).unwrap();
        assert_eq!(
            value,
            json!({
                "kind": "record_identity_mismatch",
                "recordKind": "favorite",
                "recordId": record_id,
                "recordPath": "records/favorites/ab/favorite.json"
            })
        );
    }

    #[test]
    fn orphan_dtos_keep_typed_parent_references() {
        let song_id = Uuid::from_u128(2);
        let orphan = OrphanedRecord::PlayStats {
            song_id,
            record_path: PathBuf::from("records/play-stats/ab/stats.json"),
        };
        let value = serde_json::to_value(MaintenanceOrphanedRecordDto::from(&orphan)).unwrap();
        assert_eq!(value["kind"], "play_stats");
        assert_eq!(value["songId"], song_id.to_string());
        assert_eq!(value["recordPath"], "records/play-stats/ab/stats.json");
    }
}
