//! Shared deterministic double for integration tests with or without testkit.
#![allow(dead_code, clippy::wildcard_imports)]
use echo_core::application::ports::object_store::*;
use echo_core::domain::library::durability::{CommitOutcome, CommitStatus, LibraryBatch};
use echo_core::domain::object_store::*;
use echo_core::{error::Error, LibraryRootId};
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::Mutex;
use uuid::Uuid;

#[derive(Default)]
pub struct MemoryStore(pub Mutex<StoreState>);

#[derive(Default)]
pub struct StoreState {
    pub head: Option<Snapshot>,
    pub objects: HashMap<String, Vec<u8>>,
    pub head_reads: usize,
    pub page_reads: usize,
    pub page_writes: usize,
    pub publications: usize,
    pub lose_response: bool,
    pub commits: HashMap<(LibraryRootId, Uuid), (LibraryBatch, CommitOutcome)>,
}

impl VersionStore for MemoryStore {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        let mut state = self.0.lock().unwrap();
        state.head_reads += 1;
        let snapshot = state.head.as_ref().ok_or(StoreError::Missing)?;
        let result = (known != Some(&snapshot.token)).then(|| snapshot.clone());
        drop(state);
        Ok(result)
    }

    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String> {
        let mut state = self.0.lock().unwrap();
        match (condition, &state.head) {
            (Condition::Create, None) => (),
            (Condition::Match(token), Some(s)) if token == s.token => {
                s.head.validate_successor(candidate)?;
            }
            _ => return Err(StoreError::Changed),
        }
        let token = Digest::of(&candidate.encode()?).to_string();
        state.head = Some(Snapshot {
            head: candidate.clone(),
            token: token.clone(),
        });
        state.publications += 1;
        if std::mem::take(&mut state.lose_response) {
            return Err(StoreError::Unknown);
        }
        drop(state);
        Ok(token)
    }

    fn page(&self, reference: &PageRef) -> StoreResult<Vec<u8>> {
        let mut state = self.0.lock().unwrap();
        state.page_reads += 1;
        state
            .objects
            .get(&reference.key)
            .cloned()
            .ok_or(StoreError::Missing)
    }

    fn create_page(&self, reference: &PageRef, bytes: &[u8]) -> StoreResult<()> {
        reference.validate(MAX_INDEX_BYTES)?;
        if reference.byte_len != bytes.len() || reference.digest != Digest::of(bytes) {
            return Err(StoreError::Invalid);
        }
        let mut state = self.0.lock().unwrap();
        if state.objects.contains_key(&reference.key) {
            return Err(StoreError::Changed);
        }
        state.objects.insert(reference.key.clone(), bytes.to_vec());
        state.page_writes += 1;
        drop(state);
        Ok(())
    }
}

impl ContentStore for MemoryStore {
    fn open(&self, resource: &Resource, start: Start<'_>) -> StoreResult<ContentStream> {
        let state = self.0.lock().unwrap();
        let bytes = state
            .objects
            .get(&resource.key())
            .cloned()
            .ok_or(StoreError::Missing)?;
        drop(state);
        let token = Digest::of(&bytes).to_string();
        let len = bytes.len() as u64;
        let mut reader = Cursor::new(bytes);
        if let Start::Resume { offset, token: old } = start {
            if old != token || offset >= len {
                return Err(StoreError::Changed);
            }
            reader.set_position(offset);
        }
        Ok(ContentStream {
            reader: Box::new(reader),
            token,
        })
    }

    fn create(&self, resource: &Resource, reader: &mut dyn Read) -> StoreResult<String> {
        let mut bytes = vec![];
        reader
            .read_to_end(&mut bytes)
            .map_err(|_| StoreError::Unavailable)?;
        if bytes.len() as u64 != resource.byte_len || Digest::of(&bytes) != resource.digest {
            return Err(StoreError::Invalid);
        }
        let mut state = self.0.lock().unwrap();
        if state.objects.contains_key(&resource.key()) {
            return Err(StoreError::Changed);
        }
        state.objects.insert(resource.key(), bytes);
        drop(state);
        Ok(resource.digest.to_string())
    }
}

impl DirectoryReceiver for MemoryStore {
    fn receive(&self, root: LibraryRootId, batch: &LibraryBatch) -> Result<CommitOutcome, Error> {
        batch.validate()?;
        let mut state = self.0.lock().unwrap();
        let key = (root, batch.operation_id);
        if let Some((saved, outcome)) = state.commits.get(&key) {
            if saved != batch {
                return Err(Error::conflict("operation changed"));
            }
            return Ok(outcome.clone());
        }
        let outcome = CommitOutcome {
            operation_id: batch.operation_id,
            library_commit_seq: state.commits.len() as u64 + 1,
            status: CommitStatus::Complete,
            reason: None,
        };
        state.commits.insert(key, (batch.clone(), outcome.clone()));
        drop(state);
        Ok(outcome)
    }

    fn status(&self, root: LibraryRootId, operation: Uuid) -> Result<Option<CommitOutcome>, Error> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .commits
            .get(&(root, operation))
            .map(|(_, result)| result.clone()))
    }
}

/// Simulated host storage. The key is deliberately independent of the local SQL database.
pub fn installation(
    root: LibraryRootId,
    local: echo_core::domain::library::LibraryId,
) -> writer::Installation {
    writer::Installation::load(
        root,
        local,
        Uuid::from_u128(0x98765432_1111_4000_8000_000000000001),
    )
    .unwrap()
}

pub fn standalone() -> writer::Installation {
    installation(
        LibraryRootId::from_uuid(Uuid::from_u128(1000)),
        echo_core::domain::library::LibraryId::from_uuid(Uuid::from_u128(1001)),
    )
}
