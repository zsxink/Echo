//! Report new durable completions once, including a checkpoint resealed on retry.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;

use echo_core::domain::sync::SyncBinding;

use super::{Checkpoint, FileResourceStore, TransferError};

#[derive(Default)]
pub(super) struct UnsealedCompletions(Mutex<HashMap<SyncBinding, HashSet<String>>>);

impl UnsealedCompletions {
    fn insert(&self, checkpoint: &Checkpoint) {
        self.0
            .lock()
            .expect("resource completion lock poisoned")
            .entry(checkpoint.binding)
            .or_default()
            .insert(checkpoint.progress.upload_id.clone());
    }

    fn remove(&self, binding: SyncBinding, upload: &str) -> bool {
        let mut pending = self.0.lock().expect("resource completion lock poisoned");
        let Some(uploads) = pending.get_mut(&binding) else {
            return false;
        };
        let removed = uploads.remove(upload);
        if uploads.is_empty() {
            pending.remove(&binding);
        }
        removed
    }

    pub(super) fn clear(&self, binding: SyncBinding) {
        self.0
            .lock()
            .expect("resource completion lock poisoned")
            .remove(&binding);
    }
}

impl FileResourceStore {
    pub(super) fn write_completion_checkpoint(
        &self,
        directory: &Path,
        checkpoint: &Checkpoint,
        newly_complete: bool,
    ) -> Result<(), TransferError> {
        Self::write_checkpoint(directory, checkpoint)?;
        if newly_complete {
            // The rename succeeded. An unsuccessful directory sync leaves a
            // visible but unsealed completion that a later attempt can seal.
            self.unsealed_completions.insert(checkpoint);
        }
        Self::sync_checkpoint_directory(directory)
    }

    pub(super) fn confirm_completion(&self, binding: SyncBinding, upload: &str) {
        if self.unsealed_completions.remove(binding, upload) {
            self.resource_completed();
        }
    }
}
