//! Compact, process-local copy of a verified materialization index.
//!
//! Readers use only the replay. Keep the path/digest pairs in bounded blocks
//! between edits, without retaining two strings and a tree node per file.
//! This representation is never read from or written to the library.

use crate::error::Error;
use std::{collections::BTreeMap, fmt, sync::Arc};

#[derive(Clone)]
pub(super) struct FileIndex(Arc<[Box<[u8]>]>);

impl fmt::Debug for FileIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileIndex")
            .field("blocks", &self.0.len())
            .finish()
    }
}

impl FileIndex {
    pub(super) fn pack(files: &BTreeMap<String, String>) -> Result<Self, Error> {
        const BLOCK: usize = 512;
        let mut blocks = Vec::with_capacity(files.len().div_ceil(BLOCK));
        let mut pairs = Vec::with_capacity(BLOCK.min(files.len()));
        let mut entries = files.iter();
        while entries.len() != 0 {
            pairs.clear();
            pairs.extend(entries.by_ref().take(BLOCK));
            let json = serde_json::to_vec(&pairs).map_err(invalid_index)?;
            blocks.push(lz4_flex::block::compress_prepend_size(&json).into_boxed_slice());
        }
        Ok(Self(blocks.into()))
    }

    pub(super) fn unpack(&self) -> Result<BTreeMap<String, String>, Error> {
        let mut files = BTreeMap::new();
        for block in self.0.iter() {
            let json = lz4_flex::block::decompress_size_prepended(block).map_err(invalid_index)?;
            let pairs: Vec<(String, String)> =
                serde_json::from_slice(&json).map_err(invalid_index)?;
            files.extend(pairs);
        }
        Ok(files)
    }
}

fn invalid_index(error: impl fmt::Display) -> Error {
    Error::InvariantViolation {
        why: format!("cannot restore in-memory materialization index: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_index_round_trips_empty_and_multiple_blocks_without_sharing_mutations() {
        let mut files = BTreeMap::new();
        assert_eq!(FileIndex::pack(&files).unwrap().unpack().unwrap(), files);
        for i in 0..1030 {
            files.insert(
                format!("echo/state/目录/{i}-\"\\.json"),
                format!("{i:064x}"),
            );
        }
        let cached = FileIndex::pack(&files).unwrap();
        // `unpack` rebuilds the map from the blocks, so the writer's copy is
        // independent of the cached bytes.
        let mut writer = cached.unpack().unwrap();
        assert_eq!(writer, files);
        writer.clear();
        assert_eq!(cached.unpack().unwrap(), files);
    }
}
