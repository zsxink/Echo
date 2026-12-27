//! Capacity preflight evidence: the safety limits still refuse the same
//! inputs, and the check no longer allocates on the scale of the whole library.
use super::*;
use crate::testing::heap_probe;

/// A payload far above the snapshot leaf limit of four mebibytes.
const OVERSIZED_PAYLOAD: usize = 4 * 1024 * 1024 + 64;
/// The payload size of one fact in the residency fixture.
const RESIDENCY_PAYLOAD: usize = 32 * 1024;
/// How many facts the residency fixture holds.
const RESIDENCY_FACTS: usize = 64;

fn claims(count: usize, payload: usize) -> Vec<DurableStateChange> {
    (0..count)
        .map(|index| {
            DurableStateChange::new(
                StateKind::Claim,
                uuid::Uuid::new_v4(),
                serde_json::json!({"index": index, "blob": "x".repeat(payload)}),
            )
        })
        .collect()
}

#[test]
fn library_durability_capacity_preflight_refuses_an_oversized_leaf() {
    let (dir, registry, root, library, _plane) = fixture();
    let mut change = batch(library, uuid::Uuid::new_v4(), "oversized leaf");
    change.state.extend(claims(1, OVERSIZED_PAYLOAD));
    let operation = change.operation_id;
    let error = commit(&registry, root, &change).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("snapshot leaf safety limit exceeded"),
        "{error}"
    );
    // The refusal happens before any commit marker becomes visible.
    assert!(!marker_present(dir.path(), operation));
    assert!(read_operation(&registry, root, operation)
        .unwrap()
        .is_none());
}

#[test]
fn library_durability_capacity_preflight_does_not_allocate_the_whole_library() {
    let (_dir, registry, root, library, _plane) = fixture();
    let mut change = batch(library, uuid::Uuid::new_v4(), "sized library");
    change
        .state
        .extend(claims(RESIDENCY_FACTS, RESIDENCY_PAYLOAD));
    commit(&registry, root, &change).unwrap();

    let mut hook: &mut Hook<'_> = &mut |_, _| Ok(());
    let session = super::super::begin_edit(
        &registry,
        &ValidationCache::default(),
        root,
        None,
        None,
        false,
        false,
        &mut hook,
    )
    .unwrap();
    let mut next = batch(library, uuid::Uuid::new_v4(), "next edit");
    next.state.extend(claims(1, 16));

    let payload_bytes = RESIDENCY_FACTS * RESIDENCY_PAYLOAD;
    let allocated = heap_probe::measure(|| {
        checkpoint::preflight_capacity(session.replay(), session.files(), &next).unwrap();
    });

    // The check merges the library by reference and only counts the bytes it
    // would write. A check that cloned the library would have to allocate at
    // least the payload bytes once, and the encoded document once more.
    assert!(
        allocated < payload_bytes / 4,
        "the preflight allocated {allocated} bytes for a library of {payload_bytes} payload bytes"
    );
}
