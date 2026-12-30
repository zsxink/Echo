//! Pure read-only record quality observations for automatic maintenance.
//!
//! Maintenance never deletes explicit `is_favorite: false` states and never
//! invents playlist-item `added_at` timestamps. These functions only count.

use crate::domain::library::{PortableRecord, RecordsQualityReport};

/// Count record quality observations without modifying any record.
#[must_use]
pub fn inspect_records_quality<'a>(
    records: impl IntoIterator<Item = &'a PortableRecord>,
) -> RecordsQualityReport {
    let mut report = RecordsQualityReport::default();
    for record in records {
        match record {
            PortableRecord::Favorite(favorite) => {
                report.total_favorites += 1;
                if !favorite.is_favorite {
                    report.unfavorited_favorites += 1;
                }
            }
            PortableRecord::PlaylistItem(item) => {
                report.total_playlist_items += 1;
                if item.added_at.is_none_or(|added_at| added_at == 0) {
                    report.missing_added_at += 1;
                }
            }
            _ => {}
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ids::Revision;
    use crate::domain::library::{
        DeviceId, FavoriteRecord, HybridLogicalClock, PlaylistItemRecord,
    };
    use uuid::Uuid;

    fn favorite(is_favorite: bool) -> PortableRecord {
        PortableRecord::Favorite(FavoriteRecord {
            song_uuid: Uuid::from_u128(1),
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::new(),
            hlc: HybridLogicalClock::default(),
            is_favorite,
            favorited_at: None,
        })
    }

    fn item(added_at: Option<u64>) -> PortableRecord {
        PortableRecord::PlaylistItem(PlaylistItemRecord {
            item_uuid: Uuid::from_u128(2),
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::new(),
            hlc: HybridLogicalClock::default(),
            playlist_uuid: Uuid::from_u128(3),
            song_uuid: Uuid::from_u128(1),
            position: 0,
            added_at,
        })
    }

    #[test]
    fn inspect_counts_without_modifying_values() {
        let records = [
            favorite(true),
            favorite(false),
            item(None),
            item(Some(0)),
            item(Some(1_700_000_000_000)),
        ];
        let report = inspect_records_quality(records.iter());
        assert_eq!(report.total_favorites, 2);
        assert_eq!(report.unfavorited_favorites, 1);
        assert_eq!(report.total_playlist_items, 3);
        assert_eq!(report.missing_added_at, 2);
    }
}
