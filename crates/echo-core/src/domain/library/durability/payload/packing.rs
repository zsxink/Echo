//! Bounded in-memory packing for canonical checkpoint bodies.

use super::{StatePayload, Storage};
use crate::domain::library::durability::{DurableStateChange, LibraryCheckpoint, StateKind};
use std::collections::{btree_map::ValuesMut, BTreeMap};
use std::ops::Range;
use std::sync::Arc;

/// Each range is independently decodable. Sharing its allocation with nearby
/// facts avoids tens of thousands of small allocations interleaved with JSON
/// parsing temporaries. Limit the lifetime cost of retaining any one fact.
pub(super) struct Block {
    pub(super) bytes: Box<[u8]>,
    pub(super) dictionary: Arc<[u8]>,
}

#[derive(Default)]
struct Packer {
    dictionaries: BTreeMap<StateKind, Arc<[u8]>>,
}

impl Packer {
    fn pack<'a>(&mut self, changes: impl IntoIterator<Item = &'a mut DurableStateChange>) {
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for change in changes {
            match &change.payload.0 {
                Storage::Packed(block, _) => {
                    self.dictionaries
                        .entry(change.kind)
                        .or_insert_with(|| Arc::clone(&block.dictionary));
                }
                Storage::Plain(raw) if raw.get().len() >= 512 => {
                    groups
                        .entry(change.kind)
                        .or_default()
                        .push(&mut change.payload);
                }
                Storage::Plain(_) => {}
            }
        }
        for (kind, group) in groups {
            let dictionary = self.dictionaries.entry(kind).or_insert_with(|| {
                // A small sample of several facts covers more schemas than
                // the prefix of a single document. Share it across all leaves.
                let mut sample = Vec::new();
                for payload in &group {
                    let remaining = 16 * 1024 - sample.len();
                    if remaining == 0 {
                        break;
                    }
                    let text = payload.as_str();
                    sample.extend_from_slice(&text.as_bytes()[..remaining.min(text.len())]);
                }
                Arc::from(sample)
            });
            Self::pack_group(group, dictionary);
        }
    }

    fn pack_group(group: Vec<&mut StatePayload>, dictionary: &Arc<[u8]>) {
        let mut bytes = Vec::new();
        let mut slots = Vec::new();
        for payload in group {
            let text = payload.as_str();
            let compressed =
                lz4_flex::block::compress_prepend_size_with_dict(text.as_bytes(), dictionary);
            if compressed.len() >= text.len() * 3 / 4 {
                continue;
            }
            // A larger individual body gets a dedicated block. Retaining
            // one small fact can otherwise pin megabytes of unrelated data.
            if !slots.is_empty() && bytes.len() + compressed.len() > 32 * 1024 {
                Self::finish_block(
                    std::mem::take(&mut bytes),
                    std::mem::take(&mut slots),
                    dictionary,
                );
            }
            let start = bytes.len();
            bytes.extend_from_slice(&compressed);
            slots.push((payload, start..bytes.len()));
        }
        if !slots.is_empty() {
            Self::finish_block(bytes, slots, dictionary);
        }
    }

    fn finish_block(
        bytes: Vec<u8>,
        slots: Vec<(&mut StatePayload, Range<usize>)>,
        dictionary: &Arc<[u8]>,
    ) {
        let block = Arc::new(Block {
            bytes: bytes.into_boxed_slice(),
            dictionary: Arc::clone(dictionary),
        });
        for (payload, range) in slots {
            payload.0 = Storage::Packed(Arc::clone(&block), range);
        }
    }
}

impl LibraryCheckpoint {
    /// A loader owns one packer for all the partitions of the same image.
    pub(crate) fn state_compactor() -> impl FnMut(ValuesMut<'_, String, DurableStateChange>) {
        let mut packer = Packer::default();
        move |states| packer.pack(states)
    }

    /// Used by inline checkpoints and after merging a new journal suffix.
    pub(crate) fn compact_state_payloads(&mut self) {
        Packer::default().pack(&mut self.state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn partition(start: usize) -> BTreeMap<String, DurableStateChange> {
        (start..start + 5)
            .map(|index| {
                let change = DurableStateChange::new(
                    StateKind::Claim,
                    uuid::Uuid::new_v4(),
                    serde_json::json!({"body": "测试".repeat(256), "index": index}),
                );
                (index.to_string(), change)
            })
            .collect()
    }

    fn block(change: &DurableStateChange) -> &Arc<Block> {
        let Storage::Packed(block, _) = &change.payload.0 else {
            panic!("large repetitive facts should be packed");
        };
        block
    }

    #[test]
    fn packed_partitions_share_dictionaries_and_keep_independent_byte_ranges() {
        let mut first = partition(0);
        let mut second = partition(5);
        let mut pack = LibraryCheckpoint::state_compactor();
        pack(first.values_mut());
        pack(second.values_mut());
        drop(pack);
        assert!(Arc::ptr_eq(block(&first["0"]), block(&first["4"])));
        assert!(!Arc::ptr_eq(block(&first["0"]), block(&second["5"])));
        assert!(Arc::ptr_eq(
            &block(&first["0"]).dictionary,
            &block(&second["5"]).dictionary,
        ));
        let clone = second["8"].clone();
        assert!(Arc::ptr_eq(block(&clone), block(&second["8"])));
        drop((first, second));
        assert_eq!(
            clone
                .payload
                .decode_required_field::<usize>("index")
                .unwrap(),
            8
        );
    }
}
