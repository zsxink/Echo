//! Freeze one song's metadata/lyrics overlay without touching the audio asset.
use super::{
    planned_batch, statements, storage, ControlPlanePort, DeviceId, Error, HybridLogicalClock,
    LibraryBatch, LibraryId, LibraryRootId, ObjectKey, PortableRecord, Revision, SongId,
    SongOverrideValues,
};
use crate::domain::library::OverrideRecord;
use rusqlite::{params, Connection};

pub(super) struct Overlay {
    pub root: LibraryRootId,
    pub song: SongId,
    pub values: SongOverrideValues,
    pub device: DeviceId,
    pub library: LibraryId,
    pub sequence: u64,
}

impl Overlay {
    pub(super) fn plan(
        &self,
        c: &Connection,
        _authority: &dyn ControlPlanePort,
    ) -> Result<LibraryBatch, Error> {
        let root = self.root;
        let song = self.song;
        let values = &self.values;
        let device = self.device;
        let library = self.library;
        let sequence = self.sequence;
        let visible: bool = c
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM songs WHERE uuid=?1 AND library_root_uuid=?2 AND availability<>'pending_delete')",
                params![song.to_string(), root.to_string()],
                |row| row.get(0),
            )
            .map_err(storage)?;
        if !visible {
            return Err(Error::unavailable("song", "not in active library"));
        }
        let now_secs = u64::try_from(super::super::now_ms().max(0)).unwrap_or(0) / 1000;
        c.execute(
            "INSERT INTO song_overrides(song_uuid,title,artist,album,lyrics_text,version,updated_at,revision,hlc_wall_secs,hlc_counter) VALUES(?1,?2,?3,?4,?5,0,?6,0,0,0) ON CONFLICT(song_uuid) DO UPDATE SET title=excluded.title,artist=excluded.artist,album=excluded.album,lyrics_text=excluded.lyrics_text,updated_at=excluded.updated_at",
            params![
                song.to_string(),
                values.title,
                values.artist,
                values.album,
                values.lyrics_text,
                now_secs.saturating_mul(1000),
            ],
        )
        .map_err(storage)?;
        let hlc = statements::advance_object_hlc(
            c,
            super::super::sync::KIND_OVERRIDE,
            &song.to_string(),
            now_secs,
        )?;
        let revision = super::super::sync::current_outbox_revision(
            c,
            super::super::sync::KIND_OVERRIDE,
            &song.to_string(),
        )?
        .checked_add(1)
        .ok_or_else(|| Error::conflict("override revision exhausted"))?;
        let record = OverrideRecord {
            song_uuid: song.as_uuid(),
            revision: Revision::from_u64(u64::try_from(revision).map_err(storage)?),
            updated_by_device_id: device,
            hlc: HybridLogicalClock::new(hlc.wall_secs, hlc.counter),
            title: values.title.clone(),
            artist: values.artist.clone(),
            album: values.album.clone(),
            lyrics_text: values.lyrics_text.clone(),
        };
        let payload = serde_json::to_value(&record).map_err(storage)?;
        let enqueued = statements::enqueue_object_snapshot(
            c,
            super::super::sync::KIND_OVERRIDE,
            &song.to_string(),
            &payload,
            super::super::sync::OP_UPSERT,
        )?;
        if enqueued != revision {
            return Err(Error::conflict("override outbox revision diverged"));
        }
        planned_batch(
            c,
            root,
            library,
            device,
            PortableRecord::Override(record),
            ObjectKey::Override(song),
            sequence,
        )
    }
}
