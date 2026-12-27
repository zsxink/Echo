//! Measure what one library's durable state costs to hold in memory.
//!
//! The tool reads the published coverage anchor of a real library, walks the
//! state snapshot leaves it names, and holds every durable fact in three
//! different shapes. It reports, per shape, the live heap bytes the facts
//! occupy and the wall time it took to build them.
//!
//! The three shapes are the ones this repository has used:
//!
//! - `parsed`: every payload kept as a `serde_json::Value` tree. This is the
//!   shape the replay used to hold, and the one that cost about 4.6x the bytes
//!   it was built from.
//! - `canonical`: every payload parsed and re-serialized into canonical JSON
//!   text. This is the shape the replay holds today.
//! - `raw`: every payload kept as the bytes it was read from, without a
//!   parsed tree ever being built for it.
//!
//! Usage:
//!
//! ```text
//! cargo run --release -p echo-core --example durable_state_residency -- <library-root>
//! ```
//!
//! The library root is the directory that holds `state/coverage-checkpoint.json`
//! (the `echo/` portable directory's parent). Nothing is written: the anchor
//! and the leaves are opened read-only.

use std::collections::BTreeMap;
use std::time::Instant;

use echo_core::domain::library::durability::{
    DurableStateChange, LibraryCheckpoint, StateKey, StateKind,
};
use echo_core::domain::library::{LibraryId, PortableSerialize};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::Value;

#[allow(unsafe_code)]
mod allocator {
    // Safety: the wrapper only forwards to `System`; allocation sizes come
    // from the allocator contract and atomics track live bytes without
    // touching the returned memory. The measuring flag is thread-local so a
    // background thread cannot pollute the numbers.
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub struct CountingAllocator;

    static CURRENT: AtomicUsize = AtomicUsize::new(0);

    thread_local! {
        static TRACKING: Cell<bool> = const { Cell::new(false) };
    }

    fn tracking() -> bool {
        TRACKING.try_with(Cell::get).unwrap_or(false)
    }

    pub fn start() {
        TRACKING.with(|flag| flag.set(true));
    }

    pub fn stop() {
        TRACKING.with(|flag| flag.set(false));
    }

    pub fn live() -> usize {
        CURRENT.load(Ordering::Relaxed)
    }

    pub fn reset() {
        CURRENT.store(0, Ordering::Relaxed);
    }

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let pointer = unsafe { System.alloc(layout) };
            if !pointer.is_null() && tracking() {
                CURRENT.fetch_add(layout.size(), Ordering::Relaxed);
            }
            pointer
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let pointer = unsafe { System.alloc_zeroed(layout) };
            if !pointer.is_null() && tracking() {
                CURRENT.fetch_add(layout.size(), Ordering::Relaxed);
            }
            pointer
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            if tracking() {
                CURRENT.fetch_sub(layout.size(), Ordering::Relaxed);
            }
            unsafe { System.dealloc(pointer, layout) };
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            let replacement = unsafe { System.realloc(pointer, layout, new_size) };
            if !replacement.is_null() && tracking() {
                CURRENT.fetch_sub(layout.size(), Ordering::Relaxed);
                CURRENT.fetch_add(new_size, Ordering::Relaxed);
            }
            replacement
        }
    }
}

#[global_allocator]
static ALLOCATOR: allocator::CountingAllocator = allocator::CountingAllocator;

/// One durable fact as the parsed shape used to keep it.
#[derive(Deserialize)]
#[allow(dead_code)]
struct ParsedFact {
    kind: StateKind,
    id: uuid::Uuid,
    payload: Value,
    #[serde(default)]
    key: Option<StateKey>,
}

/// One durable fact as the raw shape keeps it: no tree is ever built.
#[derive(Deserialize)]
#[allow(dead_code)]
struct RawFact {
    kind: StateKind,
    id: uuid::Uuid,
    payload: Box<RawValue>,
    #[serde(default)]
    key: Option<StateKey>,
}

/// The published anchor of a coverage image.
#[derive(Deserialize)]
struct Anchor {
    state_snapshot: Option<Leaves>,
}

#[derive(Deserialize)]
struct Leaves {
    shards: BTreeMap<String, String>,
}

/// What one shape of the durable state costs to hold.
struct Measurement {
    live_bytes: u64,
    elapsed: std::time::Duration,
}

/// Read the state snapshot leaves a published coverage anchor names.
fn read_shards(root: &std::path::Path) -> Vec<Vec<u8>> {
    let anchor_path = root.join("state/coverage-checkpoint.json");
    let anchor_bytes = match std::fs::read(&anchor_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("cannot read {}: {error}", anchor_path.display());
            std::process::exit(1);
        }
    };
    let anchor: Anchor = match serde_json::from_slice(&anchor_bytes) {
        Ok(anchor) => anchor,
        Err(error) => {
            eprintln!("cannot decode {}: {error}", anchor_path.display());
            std::process::exit(1);
        }
    };
    let Some(leaves) = anchor.state_snapshot else {
        eprintln!("the anchor publishes no state snapshot");
        std::process::exit(1);
    };
    let directory = root.join("state/checkpoint-chunks");
    let mut shards = Vec::new();
    for digest in leaves.shards.values() {
        let path = directory.join(format!("{digest}.json"));
        match std::fs::read(&path) {
            Ok(bytes) => shards.push(bytes),
            Err(error) => {
                eprintln!("cannot read {}: {error}", path.display());
                std::process::exit(1);
            }
        }
    }
    shards
}

/// Build leaves in the published format without touching a library.
///
/// The tool has to run on a machine that has no library, so it carries a
/// fixture shaped like the real one: many facts, each with a nested payload.
fn synthetic_shards() -> Vec<Vec<u8>> {
    const FACTS: usize = 2_000;
    const PER_SHARD: usize = 125;
    let mut shards = Vec::new();
    for shard in 0..FACTS / PER_SHARD {
        let mut leaf = BTreeMap::new();
        for index in 0..PER_SHARD {
            let id = uuid::Uuid::from_u128(0x9000_0000_0000_0000 + (shard * PER_SHARD + index) as u128);
            let change = DurableStateChange::new(
                StateKind::PlaybackEvent,
                id,
                serde_json::json!({
                    "kind": "playback",
                    "song": id.to_string(),
                    "tags": ["alpha", "beta", "gamma"],
                    "nested": {"played_at": 1_700_000_000_u64, "source": "local"},
                }),
            );
            leaf.insert(change.storage_key().expect("storage key"), change);
        }
        shards.push(serde_json::to_vec(&leaf).expect("leaf"));
    }
    shards
}

fn measure<T>(build: impl FnOnce() -> T) -> (T, Measurement) {
    allocator::reset();
    allocator::start();
    let started = Instant::now();
    let value = build();
    let elapsed = started.elapsed();
    allocator::stop();
    let live_bytes = allocator::live() as u64;
    (
        value,
        Measurement {
            live_bytes,
            elapsed,
        },
    )
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let shards = match arguments.next() {
        Some(root) => {
            let root = std::path::PathBuf::from(root);
            read_shards(&root)
        }
        None => {
            eprintln!("no library root given: measuring a built-in fixture instead");
            synthetic_shards()
        }
    };
    let disk_bytes = shards.iter().map(|bytes| bytes.len() as u64).sum();

    let ((parsed_leaves, parsed_entries), parsed) = measure(|| {
        let mut all = Vec::with_capacity(shards.len());
        let mut entries = 0_usize;
        for bytes in &shards {
            let leaf: BTreeMap<String, ParsedFact> = serde_json::from_slice(bytes).expect("leaf");
            entries += leaf.len();
            all.push(leaf);
        }
        (all, entries)
    });

    let ((canonical_leaves, canonical_entries), canonical) = measure(|| {
        let mut all = Vec::with_capacity(shards.len());
        let mut entries = 0_usize;
        for bytes in &shards {
            let leaf: BTreeMap<String, DurableStateChange> =
                serde_json::from_slice(bytes).expect("leaf");
            entries += leaf.len();
            all.push(leaf);
        }
        (all, entries)
    });

    let ((raw_leaves, raw_entries), raw) = measure(|| {
        let mut all = Vec::with_capacity(shards.len());
        let mut entries = 0_usize;
        for bytes in &shards {
            let leaf: BTreeMap<String, RawFact> = serde_json::from_slice(bytes).expect("leaf");
            entries += leaf.len();
            all.push(leaf);
        }
        (all, entries)
    });

    report(
        "parsed",
        parsed_entries,
        disk_bytes,
        parsed.live_bytes,
        parsed.elapsed,
    );
    report(
        "canonical",
        canonical_entries,
        disk_bytes,
        canonical.live_bytes,
        canonical.elapsed,
    );
    report("raw", raw_entries, disk_bytes, raw.live_bytes, raw.elapsed);

    // The production read path: the coverage checkpoint is loaded, its content
    // digest is recomputed over the whole library, and every fact is
    // validated. This is what a cold start and a strict recovery pay.
    let (production, production_measurement) = measure(|| {
        let mut state = Vec::with_capacity(canonical_entries);
        for bytes in &shards {
            let leaf: BTreeMap<String, DurableStateChange> =
                serde_json::from_slice(bytes).expect("leaf");
            state.extend(leaf.into_values());
        }
        let checkpoint = LibraryCheckpoint {
            library_id: LibraryId::from_uuid(uuid::Uuid::from_u128(1)),
            library_commit_seq: 1,
            head_digest: "0".repeat(64),
            records: Vec::new(),
            state,
            resources: Vec::new(),
        };
        let digest = checkpoint.content_hash().expect("content hash");
        for fact in &checkpoint.state {
            fact.validate().expect("fact");
        }
        println!("production digest: {digest}");
        checkpoint
    });
    report(
        "production",
        production.state.len(),
        disk_bytes,
        production_measurement.live_bytes,
        production_measurement.elapsed,
    );

    // The capacity preflight every commit pays. Before the change it cloned
    // the whole library and serialized the clone; the change measures the
    // merged library in place.
    let (preflight, preflight_measurement) = measure(|| {
        let merged = production.clone();
        let bytes = serde_json::to_string(&merged).expect("merged library");
        (merged, bytes.len())
    });
    println!(
        "preflight: {} bytes of merged library in {:?} (live {} B)",
        preflight.1,
        preflight_measurement.elapsed,
        preflight_measurement.live_bytes
    );

    // The replay every commit keeps in the cache. Cloning it is a deep copy of
    // every fact the library holds.
    let (replay_clone, clone_measurement) = measure(|| production.clone());
    println!(
        "replay clone: {} facts in {:?} (live {} B)",
        replay_clone.state.len(),
        clone_measurement.elapsed,
        clone_measurement.live_bytes
    );

    // The byte count the capacity preflight has to produce.
    let (serialized, serialize_measurement) = measure(|| {
        serde_json::to_string(&production).expect("library").len()
    });
    println!(
        "serialize: {serialized} bytes in {:?}",
        serialize_measurement.elapsed
    );

    // Keep the measured shapes alive until every number is printed.
    println!(
        "shards: {}, disk bytes: {disk_bytes}, held: {}/{}/{}",
        shards.len(),
        parsed_leaves.len(),
        canonical_leaves.len(),
        raw_leaves.len(),
    );
}

/// Print one shape's cost per fact.
#[allow(clippy::cast_precision_loss)]
fn report(
    name: &str,
    entries: usize,
    disk_bytes: u64,
    live_bytes: u64,
    elapsed: std::time::Duration,
) {
    let per_fact_disk = if entries == 0 {
        0.0
    } else {
        disk_bytes as f64 / entries as f64
    };
    let per_fact_live = if entries == 0 {
        0.0
    } else {
        live_bytes as f64 / entries as f64
    };
    let expansion = if per_fact_disk == 0.0 {
        0.0
    } else {
        per_fact_live / per_fact_disk
    };
    println!(
        "{name:>9}: {entries} facts, live {live_bytes} B ({:.1} MB, {per_fact_live:.0} B per fact), disk {per_fact_disk:.0} B per fact, expansion {expansion:.2}x, {elapsed:?}",
        live_bytes as f64 / 1_000_000.0,
    );
}
