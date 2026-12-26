//! Shared record summary/rendering helpers for deletion and prior-writer DTOs.

use crate::ipc::object_store_sync::ObjectStoreRecordSummaryDto;
use echo_core::domain::object_store::{Kind, Record, ResourceKind};

pub(super) fn changed_count(observed: &[Record], current: &[Record]) -> usize {
    observed
        .iter()
        .filter(|record| !current.contains(record))
        .count()
        + current
            .iter()
            .filter(|record| !observed.contains(record))
            .count()
}

pub(super) fn record_summary(record: &Record) -> ObjectStoreRecordSummaryDto {
    ObjectStoreRecordSummaryDto {
        kind: kind_name(record.kind()).to_owned(),
        object_id: record_object_id(record),
        label: record_label(record),
        detail: match record {
            Record::Song { path, .. } => Some(path.normalized().to_owned()),
            _ => None,
        },
    }
}

pub(super) const fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Song => "song",
        Kind::Favorite => "favorite",
        Kind::Playlist => "playlist",
        Kind::Member => "member",
        Kind::Overlay => "overlay",
        Kind::ArtistCover => "artist_cover",
        Kind::Statistics => "statistics",
        Kind::Tombstone => "tombstone",
        Kind::Resource => "resource",
    }
}

pub(super) fn record_object_id(record: &Record) -> String {
    match record {
        Record::Song { song_id, .. }
        | Record::Favorite { song_id, .. }
        | Record::Overlay { song_id, .. }
        | Record::Statistics { song_id, .. } => song_id.to_string(),
        Record::Playlist { playlist_id, .. } => playlist_id.to_string(),
        Record::Member { member_id, .. } => member_id.to_string(),
        Record::ArtistCover { artist_key, .. } => artist_key.clone(),
        Record::Tombstone { object_id, .. } => object_id.to_string(),
        Record::Resource { resource } => resource.digest.to_string(),
    }
}

fn record_label(record: &Record) -> String {
    match record {
        Record::Song { title, song_id, .. } => {
            title.clone().unwrap_or_else(|| format!("song {song_id}"))
        }
        Record::Favorite { liked, .. } => {
            if *liked {
                "liked".into()
            } else {
                "unliked".into()
            }
        }
        Record::Playlist { name, .. } => name.clone(),
        Record::Member { playlist_id, .. } => format!("member of {playlist_id}"),
        Record::Overlay { title, artist, .. } => title
            .clone()
            .or_else(|| artist.clone())
            .unwrap_or_else(|| "overlay".into()),
        Record::ArtistCover { .. } => "artist cover".into(),
        Record::Statistics { counters, .. } => format!(
            "plays {}",
            counters
                .iter()
                .fold(0u64, |total, counter| total.saturating_add(counter.count))
        ),
        Record::Tombstone { target, .. } => format!("tombstone {}", kind_name(*target)),
        Record::Resource { resource } => format!(
            "{} {} bytes",
            resource_kind_name(resource.kind),
            resource.byte_len
        ),
    }
}

const fn resource_kind_name(kind: ResourceKind) -> &'static str {
    match kind {
        ResourceKind::Audio => "audio",
        ResourceKind::Lyrics => "lyrics",
        ResourceKind::Image => "image",
    }
}

pub(super) fn record_value(record: Option<&Record>) -> Option<String> {
    match record? {
        Record::Favorite { liked, .. } => Some(if *liked {
            "liked".into()
        } else {
            "unliked".into()
        }),
        Record::Playlist { name, .. } => Some(name.clone()),
        Record::Overlay {
            title,
            artist,
            album,
            ..
        } => Some(format!(
            "{} / {} / {}",
            title.as_deref().unwrap_or("-"),
            artist.as_deref().unwrap_or("-"),
            album.as_deref().unwrap_or("-")
        )),
        Record::Song { title, path, .. } => Some(
            title
                .clone()
                .unwrap_or_else(|| path.normalized().to_owned()),
        ),
        Record::Member {
            playlist_id,
            song_id,
            ..
        } => Some(format!("{playlist_id}/{song_id}")),
        Record::Statistics { counters, .. } => Some(format!(
            "plays {}",
            counters
                .iter()
                .fold(0u64, |total, counter| total.saturating_add(counter.count))
        )),
        Record::ArtistCover { cover, .. } => Some(match cover {
            echo_core::domain::object_store::Cover::Set { .. } => "set".into(),
            echo_core::domain::object_store::Cover::Clear {} => "clear".into(),
        }),
        Record::Tombstone { .. } => Some("deleted".into()),
        Record::Resource { resource } => Some(format!("{} bytes", resource.byte_len)),
    }
}
