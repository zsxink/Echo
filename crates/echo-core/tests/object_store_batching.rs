//! OS-04/06/09. A deterministic clock drives the same one-shot policy for
//! an immediate control run and the default grouped publication.
#[path = "support/object_store_batching_durable.rs"]
mod durable;
#[path = "support/object_store_incremental.rs"]
mod fixture;
#[path = "support/object_store.rs"]
mod memory;
#[path = "support/object_store_batching.rs"]
mod traffic;

use echo_core::application::object_store::{
    batching::{BatchEvent, BatchWindow, Dispatch},
    incremental::Incremental,
    publication::{Goal, Progress, Publisher},
    Catalog, ObjectKey,
};
use echo_core::application::ports::object_store::{StoreError, VersionStore};
use echo_core::domain::object_store::{
    writer::{Intent, WriterState},
    Counter, Digest, Kind, Outcome, Record,
};
use std::num::NonZeroU32;
use std::time::Duration;
use traffic::{Meter, Totals};
use uuid::Uuid;

const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);
const LOCAL: Uuid = Uuid::from_u128(3);
const SONG: Uuid = Uuid::from_u128(4);
const LIST: Uuid = Uuid::from_u128(5);

fn stats(song_id: Uuid, writer_id: Uuid, count: u64) -> Record {
    Record::Statistics {
        song_id,
        counters: vec![Counter { writer_id, count }],
    }
}

fn op(record: Record) -> Intent {
    Intent {
        operation_id: Uuid::new_v4(),
        local: record,
        base: None,
    }
}

fn ids(w: &WriterState) -> Vec<Uuid> {
    w.pending().iter().map(|op| op.operation_id).collect()
}

fn peer(same_slot: bool) -> Uuid {
    let slot = Digest::of(SONG.as_bytes()).slot();
    (100..100_000)
        .map(Uuid::from_u128)
        .find(|id| (Digest::of(id.as_bytes()).slot() == slot) == same_slot)
        .unwrap()
}

struct Client<'a> {
    store: &'a Meter,
    catalog: Catalog,
    writer: WriterState,
    song: Uuid,
    window: BatchWindow,
}
impl<'a> Client<'a> {
    fn new(store: &'a Meter, writer: Uuid, song: Uuid, window: BatchWindow) -> Self {
        let catalog = Catalog::load(store).unwrap();
        let writer = crate::memory::standalone()
            .start(writer, &catalog.snapshot().head)
            .unwrap();
        Self {
            store,
            catalog,
            writer,
            song,
            window,
        }
    }
    fn play(&mut self, count: u64) -> Dispatch {
        self.writer
            .queue(op(stats(self.song, self.writer.writer_id(), count)))
            .unwrap();
        assert_eq!(self.writer.pending().len(), 1);
        self.window
            .on_event(BatchEvent::SavedPlays(1), Duration::from_secs(count))
    }
    fn burst(&mut self, second: u64, first: u64) {
        let start = Duration::from_secs(second);
        let mut deadline = None;
        for i in 0..5 {
            let n = first + i;
            for record in [
                Record::Favorite {
                    song_id: self.song,
                    liked: n % 2 == 1,
                },
                fixture::list(&format!("mix-{n}")),
            ] {
                let mut edit = op(record);
                edit.base = self.catalog.get(edit.key()).cloned();
                self.writer.queue(edit).unwrap();
                let now = start + Duration::from_millis(i * 50);
                match self.window.on_event(BatchEvent::SavedEdit, now) {
                    Dispatch::Schedule(at) => assert!(deadline.replace(at).is_none()),
                    Dispatch::Flush => {
                        let plan = self.stage();
                        self.flush(plan);
                    }
                    Dispatch::Idle => assert!(deadline.is_some()),
                }
            }
        }
        if let Some(at) = deadline {
            assert_eq!(
                self.window.on_event(BatchEvent::Deadline, at),
                Dispatch::Flush
            );
            assert_eq!(self.writer.pending().len(), 2);
            let plan = self.stage();
            self.flush(plan);
        }
    }
    fn stage(&mut self) -> echo_core::application::object_store::Prepared {
        self.catalog.refresh(self.store).unwrap();
        let publisher = Publisher {
            installation: crate::memory::standalone(),
            store: self.store,
            writer_id: self.writer.writer_id(),
        };
        let covered = ids(&self.writer);
        let before = self.store.totals();
        let plan = publisher
            .freeze(&self.catalog, &mut self.writer, &covered, |_| Ok(()))
            .unwrap();
        assert_eq!(
            self.store.totals().pages - before.pages,
            2 * covered.len(),
            "one changed page and type index per distinct edited kind"
        );
        self.store.checkpoint(&self.writer);
        plan
    }
    fn flush(&mut self, plan: echo_core::application::object_store::Prepared) {
        let publisher = Publisher {
            installation: crate::memory::standalone(),
            store: self.store,
            writer_id: self.writer.writer_id(),
        };
        match plan.publish(&mut self.catalog, self.store) {
            Ok(()) => {
                self.writer = self
                    .writer
                    .confirmed(&self.catalog.snapshot().head)
                    .unwrap();
            }
            Err(StoreError::Changed) => {
                let before = self.store.totals();
                let result = publisher
                    .resume(
                        &mut self.catalog,
                        &mut self.writer,
                        Goal::Apply,
                        |_| Ok(()),
                        |_| Ok(()),
                    )
                    .unwrap();
                self.store.retry_cost(before);
                assert!(matches!(result,Progress::Confirmed(r) if r.result==Outcome::Applied));
            }
            other => panic!("unexpected result {other:?}"),
        }
        assert!(self.writer.pending().is_empty());
    }
}

fn workload(second: Uuid, window: BatchWindow) -> Totals {
    let store = Meter::seed(&[SONG, second]);
    let mut a = Client::new(&store, A, SONG, window);
    let mut b = Client::new(&store, B, second, window);
    let song_index = a.catalog.index(Kind::Song).unwrap().clone();
    let resource_index = a.catalog.index(Kind::Resource).unwrap().clone();
    store.reset();
    for n in 1..=1000 {
        let dispatch = a.play(n);
        assert_eq!(b.play(n), dispatch);
        if dispatch == Dispatch::Flush {
            let first = a.stage();
            // Both policies race on the same session, after both writers have
            // already published. Count overlaps on real data pages, not indexes.
            let contender = (n == 64).then(|| b.stage());
            if let Some(other) = &contender {
                let index = a.catalog.index(Kind::Statistics).unwrap();
                if index
                    .ranges
                    .iter()
                    .any(|r| first.retired().contains(&r.page) && other.retired().contains(&r.page))
                {
                    store.same_page_conflict();
                }
            }
            a.flush(first);
            let second = contender.unwrap_or_else(|| b.stage());
            b.flush(second);
        }
        match n {
            64 => a.burst(n, 1),
            512 => a.burst(n, 6),
            _ => (),
        }
    }
    for client in [&mut a, &mut b] {
        assert_eq!(
            client
                .window
                .on_event(BatchEvent::Sync, Duration::from_secs(1001)),
            Dispatch::Flush
        );
        if !client.writer.pending().is_empty() {
            let plan = client.stage();
            client.flush(plan);
        }
    }
    let totals = store.totals();
    assert_eq!(totals.conflicts, 1);
    assert!(totals.retry_read > 0 && totals.retry_written > 0);
    assert_eq!(totals.retries, 1);
    let final_catalog = Catalog::load(&store).unwrap();
    assert_eq!(final_catalog.index(Kind::Song), Some(&song_index));
    assert_eq!(final_catalog.index(Kind::Resource), Some(&resource_index));
    assert_eq!(final_catalog.snapshot().head.receipts.len(), 3);
    assert_eq!(
        final_catalog.get(ObjectKey::uuid(Kind::Favorite, SONG)),
        Some(&Record::Favorite {
            song_id: SONG,
            liked: false
        })
    );
    assert_eq!(
        final_catalog.get(ObjectKey::uuid(Kind::Playlist, LIST)),
        Some(&fixture::list("mix-10"))
    );
    let expected_pages =
        if Digest::of(SONG.as_bytes()).slot() == Digest::of(second.as_bytes()).slot() {
            1
        } else {
            2
        };
    assert_eq!(
        final_catalog.index(Kind::Statistics).unwrap().ranges.len(),
        expected_pages
    );
    assert_eq!(totals.same_page_conflicts, usize::from(expected_pages == 1));
    let mut authors = vec![];
    for record in final_catalog.records() {
        if let Record::Statistics { song_id, counters } = record {
            for c in counters {
                authors.push((c.writer_id, *song_id, c.count));
            }
        }
    }
    authors.sort_unstable();
    assert_eq!(authors, vec![(A, SONG, 1000), (B, second, 1000)]);
    totals
}

#[test]
fn two_writers_each_play_one_thousand_times_in_each_layout() {
    for (name, other) in [
        ("same", SONG),
        ("neighbors", peer(true)),
        ("split", peer(false)),
    ] {
        let immediate = workload(other, BatchWindow::new(NonZeroU32::MIN, Duration::ZERO));
        let grouped = workload(other, BatchWindow::default());
        eprintln!("{name} immediate={immediate:?} grouped(32,500ms)={grouped:?}");
        assert_eq!(immediate.roots, 2000 + 20);
        assert_eq!(immediate.pages, 2 * (2000 + 20 + 1));
        assert_eq!(grouped.roots, 64 + 2);
        assert_eq!(grouped.pages, 2 * (64 + 4 + 1));
        assert!(
            grouped.written < immediate.written
                && grouped.read < immediate.read
                && grouped.requests < immediate.requests
        );
    }
}

#[test]
fn a_play_between_freeze_and_put_survives_confirmation() {
    let store = Meter::seed(&[SONG]);
    let mut client = Client::new(&store, A, SONG, BatchWindow::default());
    client.play(1);
    let plan = client.stage();
    let frozen = client.writer.frozen().unwrap().clone();
    client.play(2);
    client.play(1);
    assert_eq!(client.writer.frozen(), Some(&frozen));
    plan.publish(&mut client.catalog, &store).unwrap();
    let key = ObjectKey::uuid(Kind::Statistics, SONG);
    assert_eq!(client.catalog.get(key), Some(&stats(SONG, A, 1)));
    client.writer = client
        .writer
        .confirmed(&client.catalog.snapshot().head)
        .unwrap();
    assert_eq!(client.writer.pending().len(), 1);
    let pending = &client.writer.pending()[0];
    assert_eq!(pending.base, Some(stats(SONG, A, 1)));
    assert_eq!(pending.local, stats(SONG, A, 2));
    let plan = client.stage();
    client.flush(plan);
    assert_eq!(client.catalog.get(key), Some(&stats(SONG, A, 2)));
}

#[test]
fn pending_counts_never_regress_and_cannot_advance_a_foreign_bucket() {
    let store = Meter::seed(&[SONG]);
    let mut client = Client::new(&store, A, SONG, BatchWindow::default());
    client.play(8);
    let previous = ids(&client.writer);
    client.play(3);
    assert_eq!(client.writer.pending()[0].local, stats(SONG, A, 8));
    assert_eq!(ids(&client.writer), previous);
    let publisher = Publisher {
        installation: crate::memory::standalone(),
        store: &store,
        writer_id: A,
    };
    client.writer.queue(op(stats(SONG, B, 999))).unwrap();
    let covered = ids(&client.writer);
    store.reset();
    assert!(publisher
        .freeze(&client.catalog, &mut client.writer, &covered, |_| panic!(
            "not authorized"
        ))
        .is_err());
    assert_eq!(store.totals().pages, 0);
    assert!(client.writer.frozen().is_none());
}

#[test]
fn a_single_deadline_bounds_continuous_edits_and_no_timer_is_needed_for_plays() {
    let mut window = BatchWindow::default();
    let at = Duration::from_millis;
    assert_eq!(
        window.on_event(BatchEvent::SavedPlays(1), at(0)),
        Dispatch::Idle
    );
    assert_eq!(
        window.on_event(BatchEvent::SavedEdit, at(30)),
        Dispatch::Schedule(at(530))
    );
    assert_eq!(
        window.on_event(BatchEvent::SavedEdit, at(490)),
        Dispatch::Idle
    );
    assert_eq!(
        window.on_event(BatchEvent::Deadline, at(530)),
        Dispatch::Flush
    );
    assert_eq!(
        window.on_event(BatchEvent::Deadline, at(531)),
        Dispatch::Idle
    );
    assert_eq!(
        window.on_event(BatchEvent::SavedPlays(31), at(540)),
        Dispatch::Idle
    );
    assert_eq!(
        window.on_event(BatchEvent::SavedEdit, at(550)),
        Dispatch::Schedule(at(1050))
    );
    assert_eq!(
        window.on_event(BatchEvent::SavedPlays(1), at(560)),
        Dispatch::Flush
    );
    assert_eq!(
        window.on_event(BatchEvent::Deadline, at(1050)),
        Dispatch::Idle
    );
}
