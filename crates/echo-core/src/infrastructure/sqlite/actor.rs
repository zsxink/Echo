//! Single-owner SQLite writer actor.
//!
//! Every mutation is serialized through one dedicated OS thread, so no
//! transaction survives an `.await` or contends with a second writer.

#![allow(
    clippy::doc_markdown,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::needless_pass_by_value,
    clippy::uninlined_format_args
)]

use std::any::Any;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use rusqlite::Connection;

use crate::error::Error;

type BoxedWrite =
    Box<dyn FnOnce(&mut Connection) -> Result<(Box<dyn Any + Send>, bool), Error> + Send>;

/// An async-friendly sync wake-up. Held weakly so a dropped subscriber prunes
/// itself on the next fan-out.
type SyncWakeCallback = Arc<dyn Fn() + Send + Sync>;
type WeakSyncWakeCallback = std::sync::Weak<dyn Fn() + Send + Sync>;

struct WriteRequest {
    action: BoxedWrite,
    reply: mpsc::Sender<Result<Box<dyn Any + Send>, Error>>,
}

/// The write request queue is bounded.
///
/// A queued request owns the work it will run. Since the whole-library replay
/// is shared rather than copied, that work is a reference plus a small
/// closure, but an unbounded queue still lets a writer that falls behind
/// accumulate pending work without limit.
///
/// The capacity absorbs the bursts a local application actually produces — a
/// scan pass, an import batch, a synchronization catch-up — while keeping the
/// pending work bounded. 256 pending requests hold 256 closures and 256
/// shared handles: the queue state itself stays in the kilobytes, and the
/// library every request refers to is one shared copy rather than one copy
/// per request. A full queue makes the submitter wait for the writer to
/// drain: a write is never dropped and never fails because of the bound.
const WRITE_QUEUE_CAPACITY: usize = 256;

/// Single-owner SQLite writer. All writes are performed on its dedicated OS
/// thread, so no transaction can survive an `.await` or contend with another
/// writer connection.
#[derive(Clone)]
pub(super) struct SqliteWriteActor {
    sender: mpsc::SyncSender<WriteRequest>,
    listeners: Arc<Mutex<Vec<mpsc::Sender<()>>>>,
    sync_listeners: Arc<Mutex<Vec<mpsc::Sender<()>>>>,
    /// Async wake-ups for the same sync signal. Held weakly so a dropped
    /// subscriber prunes itself on the next fan-out.
    sync_wake_callbacks: Arc<Mutex<Vec<WeakSyncWakeCallback>>>,
    /// The requests that reached the queue and are not answered yet.
    ///
    /// Test-only: it makes the queue bound observable from a test. The count
    /// covers the queued requests plus the one the writer is running, so a
    /// queue that honours its capacity never exceeds the capacity by more
    /// than one.
    #[cfg(test)]
    pending: Arc<std::sync::atomic::AtomicUsize>,
}

impl SqliteWriteActor {
    pub(super) fn spawn(connection: Connection) -> Self {
        Self::spawn_with_capacity(connection, WRITE_QUEUE_CAPACITY)
    }

    /// Spawn a writer with an explicit queue capacity.
    ///
    /// The production capacity is [`WRITE_QUEUE_CAPACITY`]. The tests use a
    /// small one to exercise the full-queue path deterministically.
    fn spawn_with_capacity(connection: Connection, capacity: usize) -> Self {
        let (sender, receiver) = mpsc::sync_channel::<WriteRequest>(capacity);
        let listeners = Arc::new(Mutex::new(Vec::<mpsc::Sender<()>>::new()));
        let worker_listeners = Arc::clone(&listeners);
        let sync_listeners = Arc::new(Mutex::new(Vec::<mpsc::Sender<()>>::new()));
        let worker_sync_listeners = Arc::clone(&sync_listeners);
        let sync_wake_callbacks = Arc::new(Mutex::new(Vec::<
            std::sync::Weak<dyn Fn() + Send + Sync>,
        >::new()));
        let worker_sync_wake_callbacks = Arc::clone(&sync_wake_callbacks);
        thread::Builder::new()
            .name("echo-sqlite-writer".to_owned())
            .spawn(move || {
                let mut connection = connection;
                while let Ok(request) = receiver.recv() {
                    let watch_sync = !worker_sync_listeners
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .is_empty()
                        || !worker_sync_wake_callbacks
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .is_empty();
                    // Outbox ids are an AUTOINCREMENT INTEGER PRIMARY KEY, so
                    // this reads the rightmost B-tree entry rather than scanning
                    // the library. Read committed state around the whole action:
                    // a rolled-back insert must never wake synchronization.
                    let before = if watch_sync {
                        outbox_head(&connection)
                    } else {
                        Ok(None)
                    };
                    let result = before.and_then(|before| {
                        let (value, explicit_wake) = (request.action)(&mut connection)?;
                        let outbox_added =
                            watch_sync && !explicit_wake && outbox_head(&connection)? > before;
                        Ok((value, explicit_wake || outbox_added))
                    });
                    if let Ok((_, sync_work)) = &result {
                        worker_listeners
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .retain(|listener| listener.send(()).is_ok());
                        if *sync_work {
                            worker_sync_listeners
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .retain(|listener| listener.send(()).is_ok());
                            worker_sync_wake_callbacks
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .retain(|callback| {
                                    callback.upgrade().is_some_and(|callback| {
                                        callback();
                                        true
                                    })
                                });
                        }
                    }
                    let _ = request.reply.send(result.map(|(value, _)| value));
                }
            })
            .expect("creating the SQLite writer thread must succeed");
        Self {
            sender,
            listeners,
            sync_listeners,
            sync_wake_callbacks,
            #[cfg(test)]
            pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    /// Subscribe to successful writer transactions. Subscribers use this only
    /// as a coalescible wake-up hint and must re-read durable state after wake.
    pub(super) fn subscribe(&self) -> mpsc::Receiver<()> {
        let (sender, receiver) = mpsc::channel();
        self.register_listener(sender);
        receiver
    }

    pub(super) fn register_listener(&self, sender: mpsc::Sender<()>) {
        self.listeners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(sender);
    }

    /// Wake sync only for newly queued local mutations or explicitly declared
    /// background work. Ordinary writer subscribers retain their broader signal.
    pub(super) fn register_sync_listener(&self, sender: mpsc::Sender<()>) {
        self.sync_listeners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(sender);
    }

    /// The same sync signal as [`Self::register_sync_listener`], delivered
    /// through a callback instead of a channel. An async waiter can await it
    /// directly, so a long-poll no longer needs a timer to notice local work.
    /// The callback must not block: it runs on the writer thread.
    pub(super) fn register_sync_wake_callback(&self, callback: SyncWakeCallback) {
        self.sync_wake_callbacks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Arc::downgrade(&callback));
    }

    pub(super) fn run<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Connection) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        self.run_with_sync_wake(move |connection| action(connection).map(|value| (value, false)))
    }

    /// Traced variant of [`Self::run`] for synchronization performance stages.
    pub(super) fn run_traced<T: Send + 'static>(
        &self,
        operation: &'static str,
        path_kind: &'static str,
        batch_size: usize,
        action: impl FnOnce(&mut Connection) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        self.run_with_sync_wake_traced(operation, path_kind, batch_size, move |connection| {
            action(connection).map(|value| (value, false))
        })
    }

    /// The action declares sync work only after committing a durable transition.
    /// New outbox rows are detected automatically regardless of this flag.
    pub(super) fn run_with_sync_wake<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Connection) -> Result<(T, bool), Error> + Send + 'static,
    ) -> Result<T, Error> {
        self.submit(None, action)
    }

    /// Traced variant of [`Self::run_with_sync_wake`]. The writer reports the
    /// queue wait and the execution time of the action; `operation`, `path_kind`
    /// and `batch_size` are static synchronization labels (LOGGING.md §2.1).
    pub(super) fn run_with_sync_wake_traced<T: Send + 'static>(
        &self,
        operation: &'static str,
        path_kind: &'static str,
        batch_size: usize,
        action: impl FnOnce(&mut Connection) -> Result<(T, bool), Error> + Send + 'static,
    ) -> Result<T, Error> {
        self.submit(Some((operation, path_kind, batch_size)), action)
    }

    fn submit<T: Send + 'static>(
        &self,
        trace: Option<(&'static str, &'static str, usize)>,
        action: impl FnOnce(&mut Connection) -> Result<(T, bool), Error> + Send + 'static,
    ) -> Result<T, Error> {
        // Untraced requests never read the clock.
        let enqueued = trace.map(|_| std::time::Instant::now());
        let (reply, receiver) = mpsc::channel();
        // A full queue makes the submitter wait for the writer to drain. The
        // wait is the backpressure: the request is neither dropped nor failed.
        self.sender
            .send(WriteRequest {
                action: Box::new(move |connection| {
                    if let (Some((operation, path_kind, batch_size)), Some(enqueued)) =
                        (trace, enqueued)
                    {
                        crate::logging::trace_sync_phase(
                            "writer_wait",
                            operation,
                            path_kind,
                            batch_size,
                            enqueued,
                        );
                    }
                    let started = trace.map(|_| std::time::Instant::now());
                    let result = action(connection);
                    if let (Some((operation, path_kind, batch_size)), Some(started)) =
                        (trace, started)
                    {
                        crate::logging::trace_sync_phase(
                            "writer_execute",
                            operation,
                            path_kind,
                            batch_size,
                            started,
                        );
                    }
                    result.map(|(value, wake)| (Box::new(value) as _, wake))
                }),
                reply,
            })
            .map_err(|_| Error::unavailable("database writer", "writer actor stopped"))?;
        // The request reached the queue. The count lets a test observe that a
        // bounded queue never holds more than its capacity.
        #[cfg(test)]
        self.pending
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let result = receiver
            .recv()
            .map_err(|_| Error::unavailable("database writer", "writer actor stopped"))??;
        #[cfg(test)]
        let _ = self.pending.fetch_update(
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
            |value| Some(value.saturating_sub(1)),
        );
        result
            .downcast::<T>()
            .map(|boxed| *boxed)
            .map_err(|_| Error::InvariantViolation {
                why: "SQLite writer returned a result of an unexpected type".to_owned(),
            })
    }
}

/// The writer is opened only after all migrations have installed sync_outbox.
fn outbox_head(connection: &Connection) -> Result<Option<i64>, Error> {
    connection
        .prepare_cached("SELECT MAX(outbox_id) FROM sync_outbox")
        .map_err(super::support::storage)?
        .query_row([], |row| row.get(0))
        .map_err(super::support::storage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_without_sync_subscribers_does_not_query_the_outbox() {
        // There is deliberately no schema here. Normal writer actions must not
        // pay for sync queries when synchronization has no subscribers.
        let writer = SqliteWriteActor::spawn(Connection::open_in_memory().unwrap());
        assert_eq!(writer.run(|_| Ok(42)).unwrap(), 42);
    }

    #[test]
    fn a_full_write_queue_waits_for_room_instead_of_failing() {
        // The writer is occupied, so the queue fills up and every submitter
        // beyond the capacity waits for the writer to drain it. A write is
        // never dropped and never fails because of the bound.
        const CAPACITY: usize = 2;
        const SUBMITTERS: usize = 8;
        let writer =
            SqliteWriteActor::spawn_with_capacity(Connection::open_in_memory().unwrap(), CAPACITY);
        let (release, released) = mpsc::channel::<()>();
        let occupied = writer.clone();
        let worker = thread::spawn(move || {
            occupied.run(move |connection| {
                connection
                    .execute_batch("CREATE TABLE probe (value INTEGER NOT NULL)")
                    .map_err(crate::infrastructure::sqlite::support::storage)?;
                // Hold the writer until the queue has filled.
                released.recv().unwrap();
                Ok(())
            })
        });

        let barrier = Arc::new(std::sync::Barrier::new(SUBMITTERS));
        let mut submitters = Vec::new();
        for value in 0..SUBMITTERS {
            let writer = writer.clone();
            let barrier = Arc::clone(&barrier);
            let stored =
                i64::try_from(value).expect("the submitter count fits into a database integer");
            submitters.push(thread::spawn(move || {
                barrier.wait();
                writer.run(move |connection| {
                    connection
                        .execute("INSERT INTO probe (value) VALUES (?1)", [stored])
                        .map_err(crate::infrastructure::sqlite::support::storage)?;
                    Ok(value)
                })
            }));
        }

        // The queue fills while the writer is occupied.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while writer.pending.load(std::sync::atomic::Ordering::Relaxed) < CAPACITY
            && std::time::Instant::now() < deadline
        {
            thread::sleep(std::time::Duration::from_millis(5));
        }
        let depth = writer.pending.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            depth >= CAPACITY,
            "the queue must reach its capacity, observed depth {depth}"
        );
        assert!(
            depth <= CAPACITY + 1,
            "a bounded queue must never hold more than its capacity plus the running request, observed depth {depth}"
        );

        // Draining the writer lets every waiting submitter through.
        release.send(()).unwrap();
        worker.join().unwrap().unwrap();
        let mut done = Vec::new();
        for submitter in submitters {
            done.push(submitter.join().unwrap().unwrap());
        }
        done.sort_unstable();
        assert_eq!(
            done,
            (0..SUBMITTERS).collect::<Vec<usize>>(),
            "every write beyond the capacity must still be delivered"
        );

        // Every write reached the database: none was lost or duplicated.
        let rows = writer
            .run(|connection| {
                connection
                    .query_row("SELECT COUNT(*) FROM probe", [], |row| row.get::<_, i64>(0))
                    .map_err(crate::infrastructure::sqlite::support::storage)
            })
            .unwrap();
        assert_eq!(
            rows,
            i64::try_from(SUBMITTERS).expect("the submitter count fits into a database integer"),
            "no write may be lost"
        );
    }
}
