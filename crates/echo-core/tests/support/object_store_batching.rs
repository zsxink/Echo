use super::{
    ids, memory::MemoryStore, op, Catalog, Digest, Publisher, Record, Uuid, VersionStore,
    WriterState,
};
use echo_core::application::ports::object_store::{Condition, Snapshot, StoreError, StoreResult};
use echo_core::domain::object_store::{Document, Head, Mode, PageRef, Resource, ResourceKind};
use echo_core::RelativeMediaPath;
use std::collections::BTreeSet;
use std::sync::Mutex;

#[derive(Default, Debug, Clone, Copy)]
pub struct Totals {
    pub requests: usize,
    pub roots: usize,
    pub pages: usize,
    pub conflicts: usize,
    pub retries: usize,
    pub same_page_conflicts: usize,
    pub retry_read: usize,
    pub retry_written: usize,
    pub peak_checkpoint: usize,
    pub peak_receipts: usize,
    pub written: usize,
    pub read: usize,
}

#[derive(Default)]
pub struct Meter {
    inner: MemoryStore,
    totals: Mutex<Totals>,
    retry: Mutex<bool>,
}

impl Meter {
    pub fn seed(songs: &[Uuid]) -> Self {
        let store = Self::default();
        let writer_id = Uuid::from_u128(99);
        let mut head = Head::initial(Uuid::new_v4(), writer_id);
        head.mode = Mode::Normal;
        head.initial_publish.complete = true;
        store.publish(Condition::Create, &head).unwrap();
        let mut catalog = Catalog::load(&store).unwrap();
        let mut writer = crate::memory::standalone().start(writer_id, &head).unwrap();
        let mut seen = BTreeSet::new();
        for song_id in songs.iter().copied().filter(|id| seen.insert(*id)) {
            let audio = Digest::of(song_id.as_bytes());
            writer
                .queue(op(Record::Song {
                    song_id,
                    audio,
                    path: RelativeMediaPath::new(&format!("{song_id}.flac")).unwrap(),
                    added_at: 1,
                    title: None,
                    artist: None,
                    album: None,
                    lyrics: None,
                    cover: None,
                }))
                .unwrap();
            writer
                .queue(op(Record::Resource {
                    resource: Resource {
                        digest: audio,
                        resource_space_id: head.resource_space_id,
                        byte_len: 16,
                        kind: ResourceKind::Audio,
                        mime: "audio/flac".into(),
                        songs: vec![song_id],
                    },
                }))
                .unwrap();
        }
        let covered = ids(&writer);
        Publisher {
            installation: crate::memory::standalone(),
            store: &store,
            writer_id,
        }
        .freeze(&catalog, &mut writer, &covered, |_| Ok(()))
        .unwrap()
        .publish(&mut catalog, &store)
        .unwrap();
        store
    }
    pub fn checkpoint(&self, writer: &WriterState) {
        let frozen = writer.frozen().unwrap();
        let checkpoint = serde_json::to_vec(frozen).unwrap().len();
        let receipts = serde_json::to_vec(&frozen.candidate.receipts)
            .unwrap()
            .len();
        let mut totals = self.totals.lock().unwrap();
        totals.peak_checkpoint = totals.peak_checkpoint.max(checkpoint);
        totals.peak_receipts = totals.peak_receipts.max(receipts);
    }
    pub fn same_page_conflict(&self) {
        self.totals.lock().unwrap().same_page_conflicts += 1;
    }
    pub fn retry_cost(&self, before: Totals) {
        let mut totals = self.totals.lock().unwrap();
        totals.retry_read += totals.read - before.read;
        totals.retry_written += totals.written - before.written;
    }
    pub fn reset(&self) {
        *self.totals.lock().unwrap() = Totals::default();
    }
    pub fn totals(&self) -> Totals {
        *self.totals.lock().unwrap()
    }
}

impl VersionStore for Meter {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        let response = self.inner.head(known)?;
        let bytes = response
            .as_ref()
            .map(|s| s.head.encode())
            .transpose()?
            .map_or(0, |v| v.len());
        let mut totals = self.totals.lock().unwrap();
        totals.requests += 1;
        totals.read += bytes;
        drop(totals);
        Ok(response)
    }
    fn page(&self, page: &PageRef) -> StoreResult<Vec<u8>> {
        let bytes = self.inner.page(page)?;
        let mut totals = self.totals.lock().unwrap();
        totals.requests += 1;
        totals.read += bytes.len();
        drop(totals);
        Ok(bytes)
    }
    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String> {
        let bytes = candidate.encode()?.len();
        let result = self.inner.publish(condition, candidate);
        let mut totals = self.totals.lock().unwrap();
        totals.requests += 1;
        totals.written += bytes;
        if std::mem::take(&mut *self.retry.lock().unwrap()) {
            totals.retries += 1;
        }
        if result == Err(StoreError::Changed) {
            totals.conflicts += 1;
            *self.retry.lock().unwrap() = true;
        } else if result.is_ok() {
            totals.roots += 1;
        }
        drop(totals);
        result
    }
    fn create_page(&self, page: &PageRef, bytes: &[u8]) -> StoreResult<()> {
        self.inner.create_page(page, bytes)?;
        let mut totals = self.totals.lock().unwrap();
        totals.requests += 1;
        totals.pages += 1;
        totals.written += bytes.len();
        drop(totals);
        Ok(())
    }
}
