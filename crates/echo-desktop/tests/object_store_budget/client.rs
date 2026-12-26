//! Client-side ports for the budget benchmark: a TCP-backed remote store and
//! real local temp files for originals, downloads and guarded uploads.

use super::metrics::{ControlStats, ServerStatsResponse, Stats};
use super::wire::*;
use echo_core::application::ports::object_store::claims::{
    ClaimStore, ObservedClaim, OriginalMetadata,
};
use echo_core::application::ports::object_store::{
    Condition, ContentStore, ContentStream, Snapshot, Start, StoreError, StoreResult, VersionStore,
};
use echo_core::application::ports::Clock;
use echo_core::domain::object_store::{Claim, DataPage, Digest, Document, Head, PageRef, Resource};
use std::collections::BTreeMap;
use std::io::{self, Cursor, Read};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

pub struct TcpStore {
    stream: Mutex<Option<TcpStream>>,
    port: u16,
    stats: Mutex<Stats>,
    content_open_read_bytes: Arc<AtomicU64>,
    page_write_slots: Mutex<BTreeMap<(String, u8), u64>>,
    page_read_slots: Mutex<BTreeMap<(String, u8), u64>>,
}

impl TcpStore {
    pub fn connect(port: u16) -> Result<Self, String> {
        let mut last = String::new();
        for _ in 0..200 {
            match TcpStream::connect(("127.0.0.1", port)) {
                Ok(stream) => {
                    let _ = stream.set_nodelay(true);
                    return Ok(Self {
                        stream: Mutex::new(Some(stream)),
                        port,
                        stats: Mutex::new(Stats::default()),
                        content_open_read_bytes: Arc::new(AtomicU64::new(0)),
                        page_write_slots: Mutex::new(BTreeMap::new()),
                        page_read_slots: Mutex::new(BTreeMap::new()),
                    });
                }
                Err(error) => {
                    last = error.to_string();
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        Err(format!("could not connect to loopback server: {last}"))
    }

    pub fn reconnect(&self) -> StoreResult<()> {
        let stream =
            TcpStream::connect(("127.0.0.1", self.port)).map_err(|_| StoreError::Unavailable)?;
        let _ = stream.set_nodelay(true);
        *self
            .stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(stream);
        Ok(())
    }

    pub fn fork(&self) -> Result<Self, String> {
        Self::connect(self.port)
    }

    pub fn disconnect(&self) {
        *self
            .stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    pub fn page_write_slots(&self) -> BTreeMap<(String, u8), u64> {
        self.page_write_slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn page_read_slots(&self) -> BTreeMap<(String, u8), u64> {
        self.page_read_slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(super) fn request(
        &self,
        op: u8,
        meta: &[u8],
        body: &[u8],
    ) -> StoreResult<(Vec<u8>, Vec<u8>)> {
        let mut guard = self
            .stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let stream = guard.as_mut().ok_or(StoreError::Unavailable)?;
        if write_frame(stream, op, meta, body).is_err() {
            *guard = None;
            return Err(StoreError::Unavailable);
        }
        let frame = match read_frame(stream) {
            Ok(Some(frame)) => Ok(frame),
            _ => Err(StoreError::Unavailable),
        };
        let (status, meta, body) = match frame {
            Ok((status, meta, body)) => (status, meta, body),
            Err(error) => {
                *guard = None;
                return Err(error);
            }
        };
        drop(guard);
        store_error_from_status(status)?;
        Ok((meta, body))
    }

    pub(super) fn bump(&self, update: impl FnOnce(&mut Stats)) {
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        update(&mut stats);
    }

    pub fn stats(&self) -> Stats {
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        stats.content_open_hashed_bytes = self.content_open_read_bytes.load(Ordering::SeqCst);
        stats
    }

    pub fn reset(&self) -> StoreResult<()> {
        self.request(OP_RESET, &[], &[])?;
        *self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Stats::default();
        self.content_open_read_bytes.store(0, Ordering::SeqCst);
        self.page_write_slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.page_read_slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        Ok(())
    }

    pub fn server_stats(&self) -> StoreResult<ServerStatsResponse> {
        let (meta, _) = self.request(OP_STATS, &[], &[])?;
        decode(&meta).map_err(|_| StoreError::Invalid)
    }

    pub fn shutdown(&self) {
        let _ = self.request(OP_SHUTDOWN, &[], &[]);
    }

    pub fn configure(&self, config: &WireConfig) -> StoreResult<()> {
        self.request(OP_CONFIG, &encode(config), &[])?;
        Ok(())
    }

    pub fn clear(&self) -> StoreResult<()> {
        self.request(OP_CLEAR, &[], &[])?;
        self.page_write_slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.page_read_slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        Ok(())
    }

    pub fn seed_object(
        &self,
        key: &str,
        bytes: &[u8],
        modified_epoch_secs: Option<u64>,
    ) -> StoreResult<()> {
        let request = WireSeedObject {
            key: key.to_owned(),
            modified_epoch_secs,
        };
        self.request(OP_SEED_OBJECT, &encode(&request), bytes)?;
        Ok(())
    }

    pub fn seed_upload(
        &self,
        key: &str,
        upload_id: &str,
        initiated_epoch_secs: Option<u64>,
    ) -> StoreResult<()> {
        let request = WireSeedUpload {
            key: key.to_owned(),
            upload_id: upload_id.to_owned(),
            initiated_epoch_secs,
        };
        self.request(OP_SEED_UPLOAD, &encode(&request), &[])?;
        Ok(())
    }

    pub fn seed_version(&self, version: &WireSeedVersion) -> StoreResult<()> {
        self.request(OP_SEED_VERSION, &encode(version), &[])?;
        Ok(())
    }

    pub fn arm_drop_publish(&self, count: u32) -> StoreResult<()> {
        let request = WireArmDrop { count };
        self.request(OP_ARM_DROP_PUBLISH, &encode(&request), &[])?;
        Ok(())
    }
}

impl VersionStore for TcpStore {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.head_gets = stats.head_gets.saturating_add(1);
            if known.is_some() {
                stats.conditional_head_gets = stats.conditional_head_gets.saturating_add(1);
            }
        });
        let request = HeadReq {
            known: known.map(str::to_owned),
        };
        let (meta, _) = match self.request(OP_HEAD, &encode(&request), &[]) {
            Ok(value) => value,
            Err(StoreError::Missing) => {
                self.bump(|stats| stats.head_missing = stats.head_missing.saturating_add(1));
                return Err(StoreError::Missing);
            }
            Err(error) => return Err(error),
        };
        let snapshot: Option<WireSnapshot> = decode(&meta).map_err(|_| StoreError::Invalid)?;
        if snapshot.is_none() {
            self.bump(|stats| stats.head_unchanged = stats.head_unchanged.saturating_add(1));
        }
        Ok(snapshot.map(|value| Snapshot {
            head: value.head,
            token: value.token,
        }))
    }

    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.root_writes = stats.root_writes.saturating_add(1);
        });
        let request = PublishReq {
            condition: condition.into(),
            candidate: candidate.clone(),
        };
        match self.request(OP_PUBLISH, &encode(&request), &[]) {
            Ok((meta, _)) => {
                let token: String = decode(&meta).map_err(|_| StoreError::Invalid)?;
                let len = candidate.encode().map_or(0, |bytes| bytes.len() as u64);
                self.bump(|stats| {
                    stats.root_writes_ok = stats.root_writes_ok.saturating_add(1);
                    stats.root_write_bytes = stats.root_write_bytes.saturating_add(len);
                });
                Ok(token)
            }
            Err(StoreError::Changed) => {
                self.bump(|stats| {
                    stats.root_writes_changed = stats.root_writes_changed.saturating_add(1);
                });
                Err(StoreError::Changed)
            }
            Err(error) => Err(error),
        }
    }

    fn page(&self, reference: &PageRef) -> StoreResult<Vec<u8>> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.page_gets = stats.page_gets.saturating_add(1);
        });
        let request = PageReq {
            reference: reference.clone(),
        };
        let (_, body) = self.request(OP_PAGE, &encode(&request), &[])?;
        if let Ok(page) = DataPage::decode(&body) {
            let mut slots = self
                .page_read_slots
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let key = (format!("{:?}", page.kind), page.slot);
            let count = slots.entry(key).or_default();
            *count = count.saturating_add(1);
            drop(slots);
        }
        let len = body.len() as u64;
        self.bump(|stats| {
            stats.page_get_bytes = stats.page_get_bytes.saturating_add(len);
            stats.page_get_hashed_bytes = stats.page_get_hashed_bytes.saturating_add(len);
        });
        Ok(body)
    }

    fn create_page(&self, reference: &PageRef, bytes: &[u8]) -> StoreResult<()> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.page_puts = stats.page_puts.saturating_add(1);
        });
        let request = PageReq {
            reference: reference.clone(),
        };
        self.request(OP_CREATE_PAGE, &encode(&request), bytes)?;
        if let Ok(page) = DataPage::decode(bytes) {
            let mut slots = self
                .page_write_slots
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let key = (format!("{:?}", page.kind), page.slot);
            let count = slots.entry(key).or_default();
            *count = count.saturating_add(1);
            drop(slots);
        }
        let len = bytes.len() as u64;
        self.bump(|stats| {
            stats.page_put_bytes = stats.page_put_bytes.saturating_add(len);
            stats.page_put_hashed_bytes = stats.page_put_hashed_bytes.saturating_add(len);
        });
        Ok(())
    }
}

impl ContentStore for TcpStore {
    fn open(&self, resource: &Resource, start: Start<'_>) -> StoreResult<ContentStream> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.content_opens = stats.content_opens.saturating_add(1);
        });
        let request = ContentOpenReq {
            resource: resource.clone(),
            start: start.into(),
        };
        let (meta, body) = match self.request(OP_CONTENT_OPEN, &encode(&request), &[]) {
            Ok(value) => value,
            Err(StoreError::Missing) => {
                self.bump(|stats| {
                    stats.content_open_missing = stats.content_open_missing.saturating_add(1);
                });
                return Err(StoreError::Missing);
            }
            Err(error) => return Err(error),
        };
        let token: String = decode(&meta).map_err(|_| StoreError::Invalid)?;
        let len = body.len() as u64;
        self.bump(|stats| {
            stats.content_open_bytes = stats.content_open_bytes.saturating_add(len);
        });
        let reader = Box::new(CountingReader {
            inner: Cursor::new(body),
            counter: self.content_open_read_bytes.clone(),
        });
        Ok(ContentStream { reader, token })
    }

    fn create(&self, resource: &Resource, reader: &mut dyn Read) -> StoreResult<String> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.content_creates = stats.content_creates.saturating_add(1);
        });
        let mut bytes = Vec::new();
        let mut buffer = vec![0u8; 64 * 1024];
        let mut peak = 0usize;
        loop {
            let read = reader
                .read(&mut buffer)
                .map_err(|_| StoreError::Unavailable)?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..read]);
            peak = peak.max(bytes.len());
        }
        let len = bytes.len() as u64;
        if len != resource.byte_len || Digest::of(&bytes) != resource.digest {
            return Err(StoreError::Invalid);
        }
        self.bump(|stats| {
            stats.content_upload_bytes = stats.content_upload_bytes.saturating_add(len);
            stats.content_create_hashed_bytes =
                stats.content_create_hashed_bytes.saturating_add(len);
            stats.upload_buffer_peak_bytes = stats.upload_buffer_peak_bytes.max(peak as u64);
        });
        match self.request(OP_CONTENT_CREATE, &encode(resource), &bytes) {
            Ok((meta, _)) => decode(&meta).map_err(|_| StoreError::Invalid),
            Err(StoreError::Changed) => {
                self.bump(|stats| {
                    stats.content_create_changed = stats.content_create_changed.saturating_add(1);
                });
                Err(StoreError::Changed)
            }
            Err(error) => Err(error),
        }
    }
}

impl ClaimStore for TcpStore {
    fn read_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
    ) -> StoreResult<Option<ObservedClaim>> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.claim_reads = stats.claim_reads.saturating_add(1);
        });
        let request = ClaimKey {
            space: resource_space_id,
            digest,
        };
        let (meta, _) = self.request(OP_READ_CLAIM, &encode(&request), &[])?;
        let observed: Option<WireObserved> = decode(&meta).map_err(|_| StoreError::Invalid)?;
        if let Some(observed) = observed {
            let len = observed
                .claim
                .encode()
                .map_or(0, |bytes| bytes.len() as u64);
            self.bump(|stats| {
                stats.claim_bytes_read = stats.claim_bytes_read.saturating_add(len);
            });
            Ok(Some(ObservedClaim {
                claim: observed.claim,
                token: observed.token,
            }))
        } else {
            Ok(None)
        }
    }

    fn create_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        claim: &Claim,
    ) -> StoreResult<String> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.claim_creates = stats.claim_creates.saturating_add(1);
        });
        let request = CreateClaimReq {
            space: resource_space_id,
            digest,
            claim: claim.clone(),
        };
        let (meta, _) = self.request(OP_CREATE_CLAIM, &encode(&request), &[])?;
        let len = claim.encode().map_or(0, |bytes| bytes.len() as u64);
        self.bump(|stats| {
            stats.claim_bytes_written = stats.claim_bytes_written.saturating_add(len);
        });
        decode(&meta).map_err(|_| StoreError::Invalid)
    }

    fn replace_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        expected: &str,
        claim: &Claim,
    ) -> StoreResult<String> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.claim_replaces = stats.claim_replaces.saturating_add(1);
        });
        let request = ReplaceClaimReq {
            space: resource_space_id,
            digest,
            expected: expected.to_owned(),
            claim: claim.clone(),
        };
        let (meta, _) = self.request(OP_REPLACE_CLAIM, &encode(&request), &[])?;
        let len = claim.encode().map_or(0, |bytes| bytes.len() as u64);
        self.bump(|stats| {
            stats.claim_bytes_written = stats.claim_bytes_written.saturating_add(len);
        });
        decode(&meta).map_err(|_| StoreError::Invalid)
    }

    fn delete_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        token: &str,
    ) -> StoreResult<()> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.claim_deletes = stats.claim_deletes.saturating_add(1);
        });
        let request = DeleteClaimReq {
            space: resource_space_id,
            digest,
            token: token.to_owned(),
        };
        self.request(OP_DELETE_CLAIM, &encode(&request), &[])?;
        Ok(())
    }

    fn head_original(&self, resource: &Resource) -> StoreResult<Option<OriginalMetadata>> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.original_heads = stats.original_heads.saturating_add(1);
        });
        let (meta, _) = self.request(OP_HEAD_ORIGINAL, &encode(resource), &[])?;
        let metadata: Option<WireOriginalMetadata> =
            decode(&meta).map_err(|_| StoreError::Invalid)?;
        Ok(metadata.map(|value| OriginalMetadata {
            byte_len: value.byte_len,
            token: value.token,
        }))
    }
}

struct CountingReader {
    inner: Cursor<Vec<u8>>,
    counter: Arc<AtomicU64>,
}

impl Read for CountingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        self.counter.fetch_add(read as u64, Ordering::SeqCst);
        Ok(read)
    }
}

pub use super::files::{FileTransferSource, GuardedTransfer, RealFiles};

#[allow(dead_code)]
fn _assert_types(_: &ControlStats, _: &dyn Clock) {}
