//! Residency evidence: the resident cost of a fact is its canonical bytes.
//!
//! The regression this guards against is the parsed-tree residency: a fact
//! held as a `serde_json::Value` tree costs several times the bytes it
//! occupies on disk, and a whole-library replay paid that multiplier for every
//! fact it kept alive. The facts below are held in both forms inside one
//! process so the two costs can be compared without consulting history.
use super::*;
use crate::testing::heap_probe;
use serde_json::{json, Value};

/// How many facts the fixture holds.
const FACTS: usize = 64;
/// How many fields every payload carries.
const FIELDS: usize = 40;

/// A payload shaped like a real fact: many short fields and a nested array.
///
/// The shape matters. A payload made of one long string would cost about the
/// same parsed as it does canonical, and would prove nothing.
fn payload(index: usize) -> Value {
    let fields: Vec<(String, Value)> = (0..FIELDS)
        .map(|field| {
            (
                format!("field_{field:02}"),
                json!({
                    "index": index,
                    "tag": format!("t{field}"),
                    "flags": [true, false, null],
                }),
            )
        })
        .collect();
    let mut value = json!({"schema": "echo.residency.fixture.v1"});
    let object = value.as_object_mut().expect("object");
    for (key, field) in fields {
        object.insert(key, field);
    }
    value
}

/// The facts in their canonical form.
fn facts() -> Vec<DurableStateChange> {
    (0..FACTS)
        .map(|index| {
            DurableStateChange::new(
                StateKind::PlaybackEvent,
                uuid::Uuid::from_u128(0x5200_0000_0000_0000 + index as u128),
                payload(index),
            )
        })
        .collect()
}

/// The same facts in their parsed form.
fn parsed() -> Vec<Value> {
    (0..FACTS).map(payload).collect()
}

#[test]
fn library_durability_a_fact_resides_in_its_canonical_bytes() {
    let changes = facts();
    let canonical: usize = changes
        .iter()
        .map(|change| change.payload.as_str().len())
        .sum();

    // Cloning a fact copies its canonical text and nothing else, so the clone
    // is a fair stand-in for what the fact keeps alive.
    let resident = heap_probe::measure(|| {
        let _held = changes.clone();
    });

    assert!(
        resident < canonical * 2,
        "the facts reside in {resident} bytes for {canonical} canonical bytes"
    );
}

#[test]
fn library_durability_the_canonical_form_costs_less_than_the_parsed_form() {
    let changes = facts();
    let parsed = parsed();

    let resident = heap_probe::measure(|| {
        let _held = changes.clone();
    });
    let parsed_resident = heap_probe::measure(|| {
        let _held = parsed.clone();
    });

    eprintln!(
        "residency: {FACTS} facts, canonical {resident} bytes, parsed {parsed_resident} bytes, \
         parsed is {}x the canonical form",
        parsed_resident / resident.max(1)
    );

    assert!(
        parsed_resident > resident * 2,
        "the parsed form costs {parsed_resident} bytes, the canonical form {resident} bytes"
    );
}

/// A payload large enough that parsing the whole library would show up.
fn large_payload(index: usize) -> Value {
    json!({
        "kind": index,
        "schema": "echo.residency.fixture.v1",
        "blob": "x".repeat(32 * 1024),
    })
}

#[test]
fn library_durability_a_checkpoint_read_back_resides_in_its_canonical_bytes() {
    let checkpoint = LibraryCheckpoint {
        library_id: LibraryId::from_uuid(uuid::Uuid::from_u128(0x5500_0000_0000_0001)),
        library_commit_seq: 7,
        head_digest: "c".repeat(64),
        records: vec![],
        state: facts(),
        resources: vec![],
    };
    let encoded = serde_json::to_string(&checkpoint).expect("checkpoint");
    // The production read path: the checkpoint is read from its bytes.
    let read_back: LibraryCheckpoint = serde_json::from_str(&encoded).expect("checkpoint");
    let canonical: usize = read_back
        .state
        .iter()
        .map(|change| change.payload.as_str().len())
        .sum();

    let resident = heap_probe::measure(|| {
        let _held = read_back.state.clone();
    });

    assert!(
        resident < canonical * 2,
        "the replay of a checkpoint read back resides in {resident} bytes for {canonical} \
         canonical bytes"
    );
}

#[test]
fn library_durability_only_the_needed_fact_is_parsed() {
    let changes: Vec<DurableStateChange> = (0..FACTS)
        .map(|index| {
            DurableStateChange::new(
                StateKind::PlaybackEvent,
                uuid::Uuid::from_u128(0x5300_0000_0000_0000 + index as u128),
                large_payload(index),
            )
        })
        .collect();
    let canonical: usize = changes
        .iter()
        .map(|change| change.payload.as_str().len())
        .sum();

    let allocated = heap_probe::measure(|| {
        let _kind = changes[0]
            .payload
            .decode_field::<u64>("kind")
            .expect("field");
    });

    // Reading one field of one fact must not cost the library. A rule that
    // turned the whole replay into parsed trees would allocate at least the
    // canonical bytes of every fact.
    assert!(
        allocated < canonical / 8,
        "reading one field allocated {allocated} bytes for a library of {canonical} bytes"
    );
}

#[test]
fn library_durability_sharing_validating_and_hashing_do_not_copy_the_checkpoint() {
    let image = LibraryCheckpoint {
        library_id: LibraryId::from_uuid(uuid::Uuid::new_v4()),
        library_commit_seq: 1,
        head_digest: "a".repeat(64),
        records: vec![],
        state: (0..FACTS)
            .map(|index| {
                DurableStateChange::new(
                    StateKind::Claim,
                    uuid::Uuid::new_v4(),
                    large_payload(index),
                )
            })
            .collect(),
        resources: vec![],
    };
    let bytes = image.to_canonical_json().unwrap();
    let expected = blake3::hash(bytes.as_bytes()).to_hex().to_string();
    let replay = LibraryReplay {
        checkpoint: Some(image.into()),
        commits: vec![],
    };
    let allocated = heap_probe::measure(|| {
        let cached = replay.clone();
        let checkpoint = cached.checkpoint.as_deref().unwrap();
        checkpoint.validate_contents().unwrap();
        assert_eq!(checkpoint.content_hash().unwrap(), expected);
    });
    assert!(
        allocated < bytes.len() / 8,
        "{allocated} bytes allocated for a {} byte checkpoint",
        bytes.len()
    );
}

#[test]
fn library_durability_compact_bodies_preserve_canonical_bytes_and_random_access() {
    let mut image = LibraryCheckpoint {
        library_id: LibraryId::from_uuid(uuid::Uuid::new_v4()),
        library_commit_seq: 7,
        head_digest: "a".repeat(64),
        records: vec![],
        state: facts(),
        resources: vec![],
    };
    image.state.push(DurableStateChange::new(
        StateKind::Claim,
        uuid::Uuid::new_v4(),
        json!({"name": "归档 🎵".repeat(1000)}),
    ));
    image.state.push(DurableStateChange::new(
        StateKind::Claim,
        uuid::Uuid::new_v4(),
        json!({"short": true}),
    ));
    let plain = image.clone();
    let bytes = plain.to_canonical_json().unwrap();
    image.compact_state_payloads();
    image.compact_state_payloads();
    let resident = heap_probe::measure(|| drop(image.clone()));
    assert!(
        resident < bytes.len() / 2,
        "{resident} for {} bytes",
        bytes.len()
    );
    assert_eq!(image, plain);
    assert_eq!(image.to_canonical_json().unwrap(), bytes);
    assert_eq!(image.content_hash().unwrap(), plain.content_hash().unwrap());
    let allocated = heap_probe::measure(|| {
        let one = &image.state[FACTS - 1].payload;
        assert_eq!(one.get("field_01").unwrap()["index"], FACTS - 1);
    });
    assert!(allocated < bytes.len() / 8);
    let edited = image.state[FACTS]
        .payload
        .clone()
        .mutate(|body| {
            body["name"] = json!("replacement");
            Ok(())
        })
        .unwrap();
    assert_eq!(edited.get("name"), Some(json!("replacement")));
    assert_eq!(image, plain);
}

#[test]
fn library_durability_packed_checkpoint_hash_streams_small_bodies_without_heap_buffers() {
    let mut image = LibraryCheckpoint {
        library_id: LibraryId::from_uuid(uuid::Uuid::new_v4()),
        library_commit_seq: 5,
        head_digest: "a".repeat(64),
        records: vec![],
        state: facts(),
        resources: vec![],
    };
    let digest = image.content_hash().unwrap();
    let canonical_len = image.to_canonical_json().unwrap().len();
    image.compact_state_payloads();
    let allocated = heap_probe::measure(|| assert_eq!(image.content_hash().unwrap(), digest));
    assert!(
        allocated < canonical_len / 8,
        "{allocated} for {canonical_len} bytes"
    );
}
