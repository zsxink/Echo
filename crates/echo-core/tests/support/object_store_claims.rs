//! Deterministic in-memory claim store and shared-root helpers.
#![allow(dead_code, clippy::missing_panics_doc)]

use echo_core::application::ports::object_store::claims::{
    ClaimStore, ObservedClaim, OriginalMetadata,
};
use echo_core::application::ports::object_store::{
    Condition, Snapshot, StoreError, StoreResult, VersionStore,
};
use echo_core::domain::object_store::{
    Claim, ClaimState, Digest, Document, Head, Mode, Resource, ResourceKind,
};
use echo_core::RelativeMediaPath;
use std::collections::{BTreeMap, VecDeque};
use uuid::Uuid;

#[derive(Default)]
pub struct FakeClaims {
    pub state: std::sync::Mutex<ClaimStateMap>,
}

#[derive(Default)]
pub struct ClaimStateMap {
    pub claims: BTreeMap<(Uuid, Digest), (Claim, String)>,
    pub originals: BTreeMap<Digest, OriginalMetadata>,
    pub create: VecDeque<(StoreError, bool)>,
    pub replace: VecDeque<(StoreError, bool)>,
    pub delete: VecDeque<StoreError>,
    pub read: VecDeque<StoreError>,
    pub tokens: u64,
    pub creates: usize,
    pub replaces: usize,
    pub deletes: usize,
    pub reads: usize,
}

impl FakeClaims {
    pub fn new() -> Self {
        Self::default()
    }

    fn token(state: &mut ClaimStateMap) -> String {
        state.tokens += 1;
        format!("etag-{}", state.tokens)
    }

    pub fn seed(&self, claim: Claim, token: &str) {
        self.state.lock().unwrap().claims.insert(
            (claim.resource_space_id, claim.digest),
            (claim, token.into()),
        );
    }

    pub fn get(&self, space: Uuid, digest: Digest) -> Option<(Claim, String)> {
        self.state
            .lock()
            .unwrap()
            .claims
            .get(&(space, digest))
            .cloned()
    }

    pub fn set_original(&self, digest: Digest, byte_len: u64, token: &str) {
        self.state.lock().unwrap().originals.insert(
            digest,
            OriginalMetadata {
                byte_len,
                token: token.into(),
            },
        );
    }

    pub fn fail_create(&self, error: StoreError, apply: bool) {
        self.state.lock().unwrap().create.push_back((error, apply));
    }

    pub fn fail_replace(&self, error: StoreError, apply: bool) {
        self.state.lock().unwrap().replace.push_back((error, apply));
    }

    pub fn fail_delete(&self, error: StoreError) {
        self.state.lock().unwrap().delete.push_back(error);
    }

    pub fn fail_read(&self, error: StoreError) {
        self.state.lock().unwrap().read.push_back(error);
    }

    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let state = self.state.lock().unwrap();
        (state.reads, state.creates, state.replaces, state.deletes)
    }
}

impl ClaimStore for FakeClaims {
    fn read_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
    ) -> StoreResult<Option<ObservedClaim>> {
        let mut state = self.state.lock().unwrap();
        state.reads += 1;
        if let Some(error) = state.read.pop_front() {
            return Err(error);
        }
        Ok(state
            .claims
            .get(&(resource_space_id, digest))
            .map(|(claim, token)| ObservedClaim {
                claim: claim.clone(),
                token: token.clone(),
            }))
    }

    fn create_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        claim: &Claim,
    ) -> StoreResult<String> {
        let mut state = self.state.lock().unwrap();
        state.creates += 1;
        let failure = state.create.pop_front();
        if let Some((error, apply)) = failure {
            if apply {
                let token = Self::token(&mut state);
                state
                    .claims
                    .insert((resource_space_id, digest), (claim.clone(), token));
            }
            return Err(error);
        }
        if state.claims.contains_key(&(resource_space_id, digest)) {
            return Err(StoreError::Changed);
        }
        let token = Self::token(&mut state);
        state
            .claims
            .insert((resource_space_id, digest), (claim.clone(), token.clone()));
        drop(state);
        Ok(token)
    }

    fn replace_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        expected: &str,
        claim: &Claim,
    ) -> StoreResult<String> {
        let mut state = self.state.lock().unwrap();
        state.replaces += 1;
        let failure = state.replace.pop_front();
        if let Some((error, apply)) = failure {
            if apply {
                let token = Self::token(&mut state);
                state
                    .claims
                    .insert((resource_space_id, digest), (claim.clone(), token));
            }
            return Err(error);
        }
        let Some((current, token)) = state.claims.get(&(resource_space_id, digest)) else {
            return Err(StoreError::Missing);
        };
        if token != expected {
            return Err(StoreError::Changed);
        }
        let _ = current;
        let token = Self::token(&mut state);
        state
            .claims
            .insert((resource_space_id, digest), (claim.clone(), token.clone()));
        drop(state);
        Ok(token)
    }

    fn delete_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        token: &str,
    ) -> StoreResult<()> {
        let mut state = self.state.lock().unwrap();
        state.deletes += 1;
        if let Some(error) = state.delete.pop_front() {
            return Err(error);
        }
        match state.claims.get(&(resource_space_id, digest)) {
            Some((_, current)) if current == token => {
                state.claims.remove(&(resource_space_id, digest));
                drop(state);
                Ok(())
            }
            Some(_) => Err(StoreError::Changed),
            None => Err(StoreError::Missing),
        }
    }

    fn head_original(&self, resource: &Resource) -> StoreResult<Option<OriginalMetadata>> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .originals
            .get(&resource.digest)
            .cloned())
    }
}

pub fn head(library_id: Uuid, writer_id: Uuid, space: Uuid, mode: Mode) -> Head {
    let mut head = Head::initial(library_id, writer_id);
    head.mode = mode;
    head.resource_space_id = space;
    head.initial_publish.complete = mode == Mode::Normal;
    head
}

pub fn shared_head(library_id: Uuid, writer_id: Uuid, space: Uuid) -> Head {
    head(library_id, writer_id, space, Mode::Normal)
}

pub fn publish_head(store: &super::memory::MemoryStore, head: &Head) -> Snapshot {
    let token = store.publish(Condition::Create, head).unwrap();
    Snapshot {
        head: head.clone(),
        token,
    }
}

pub fn replace_head(store: &super::memory::MemoryStore, head: Head) -> Snapshot {
    let token = Digest::of(&head.encode().unwrap()).to_string();
    store.0.lock().unwrap().head = Some(Snapshot {
        head: head.clone(),
        token: token.clone(),
    });
    Snapshot { head, token }
}

pub fn resource(space: Uuid, bytes: &[u8]) -> Resource {
    Resource {
        digest: Digest::of(bytes),
        byte_len: bytes.len() as u64,
        resource_space_id: space,
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![Uuid::from_u128(0x50)],
    }
}

pub const fn held_claim(
    library_id: Uuid,
    resource: &Resource,
    writer_id: Uuid,
    attempt_id: Uuid,
) -> Claim {
    Claim {
        format_version: 1,
        library_id,
        resource_space_id: resource.resource_space_id,
        digest: resource.digest,
        byte_len: resource.byte_len,
        writer_id,
        attempt_id,
        sequence: 1,
        state: ClaimState::Held { ttl_seconds: 90 },
    }
}

pub fn complete_claim(
    library_id: Uuid,
    resource: &Resource,
    writer_id: Uuid,
    attempt_id: Uuid,
    etag: &str,
) -> Claim {
    Claim {
        format_version: 1,
        library_id,
        resource_space_id: resource.resource_space_id,
        digest: resource.digest,
        byte_len: resource.byte_len,
        writer_id,
        attempt_id,
        sequence: 2,
        state: ClaimState::Complete {
            key: echo_core::domain::object_store::blob_key(
                resource.resource_space_id,
                resource.digest,
            ),
            etag: etag.into(),
        },
    }
}

pub fn media_path(value: &str) -> RelativeMediaPath {
    RelativeMediaPath::new(value).unwrap()
}

/// Shared claim deadlines must also be deterministic when the integration
/// target runs alone, without the optional desktop testkit.
#[derive(Clone, Default)]
pub struct ManualClock(std::sync::Arc<std::sync::atomic::AtomicU64>);

impl ManualClock {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn advance_ms(&self, millis: u64) {
        self.0
            .fetch_add(millis, std::sync::atomic::Ordering::Relaxed);
    }
}

impl echo_core::application::ports::Clock for ManualClock {
    fn now_monotonic(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.0.load(std::sync::atomic::Ordering::Relaxed))
    }

    fn now_wall(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000) + self.now_monotonic()
    }
}
