//! Removal preconditions checked before any operation marker is published.

use super::{invalid, portable, LIMIT};
use crate::domain::ids::LibraryRootId;
use crate::domain::library::durability::LibraryBatch;
use crate::error::Error;
use crate::infrastructure::filesystem::RootRegistry;
use std::collections::BTreeMap;

/// Verify every declared removal against the index and live disk bytes.
///
/// A target must exist in the index, on disk, or both; every existing copy
/// must match the expected digest. Any mismatch rejects the whole batch before
/// `prepared.json` or `committed.json` can be published.
pub(super) fn verify_preconditions(
    registry: &RootRegistry,
    root: LibraryRootId,
    files: &BTreeMap<String, String>,
    batch: &LibraryBatch,
) -> Result<(), Error> {
    for removal in &batch.record_removals {
        verify_target(
            registry,
            root,
            files,
            &removal.relative_path()?,
            &removal.expected_digest,
            portable::MAX_RECORD_BYTES,
        )?;
    }
    for removal in &batch.state_removals {
        verify_target(
            registry,
            root,
            files,
            &removal.relative_path()?,
            &removal.expected_digest,
            LIMIT,
        )?;
    }
    Ok(())
}

fn verify_target(
    registry: &RootRegistry,
    root: LibraryRootId,
    files: &BTreeMap<String, String>,
    path: &str,
    expected: &str,
    limit: usize,
) -> Result<(), Error> {
    let indexed = files.get(path).map(String::as_str);
    if indexed.is_some_and(|digest| digest != expected) {
        return Err(invalid("record/state removal precondition mismatch"));
    }
    let actual = portable::read(registry, root, path, limit)?;
    let actual_digest = actual
        .as_ref()
        .map(|raw| blake3::hash(raw.as_bytes()).to_hex().to_string());
    if actual_digest
        .as_deref()
        .is_some_and(|digest| digest != expected)
    {
        return Err(invalid("record/state removal precondition mismatch"));
    }
    if indexed.is_none() && actual_digest.is_none() {
        return Err(invalid("record/state removal precondition mismatch"));
    }
    Ok(())
}
