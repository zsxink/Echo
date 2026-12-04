use super::*;
use std::sync::{mpsc, Arc};
use std::time::Duration;

#[test]
fn closing_rejects_fresh_outer_operations() {
    let gate = LocalActivity::default();
    let closing = gate.close().unwrap();
    assert!(gate.enter(ActivityKind::Scan).is_err());
    assert!(gate.exclusive().is_err());
    drop(closing);
    assert!(gate.enter(ActivityKind::Scan).is_ok());
}

#[test]
fn admitted_thread_can_nest_while_closing_and_drain_waits() {
    let gate = Arc::new(LocalActivity::default());
    let (ready, received) = mpsc::channel();
    let (release, proceed) = mpsc::channel();
    let other = Arc::clone(&gate);
    let worker = thread::spawn(move || {
        let _outer = other.enter(ActivityKind::Scan).unwrap();
        ready.send(()).unwrap();
        proceed.recv().unwrap();
        let _nested = other.enter(ActivityKind::Scan).unwrap();
        assert!(other.close().is_err());
    });
    received.recv().unwrap();
    let closing = gate.close().unwrap();
    assert!(gate.enter(ActivityKind::Scan).is_err());
    release.send(()).unwrap();
    closing.drain(Duration::from_secs(5));
    worker.join().unwrap();
    let _ = closing.seal(Duration::from_secs(5));
    assert!(gate.enter(ActivityKind::Scan).is_err());
}

#[test]
fn held_kinds_name_the_outermost_admission_of_each_holder() {
    let gate = LocalActivity::default();
    assert!(gate.held_kinds().is_empty());
    let outer = gate.enter(ActivityKind::Scan).unwrap();
    assert_eq!(gate.held_kinds(), [ActivityKind::Scan]);
    // A nested admission is released first, so it must not rename the holder.
    let nested = gate.enter(ActivityKind::LocalWrite).unwrap();
    assert_eq!(gate.held_kinds(), [ActivityKind::Scan]);
    drop(nested);
    assert_eq!(gate.held_kinds(), [ActivityKind::Scan]);
    drop(outer);
    assert!(gate.held_kinds().is_empty());
}

#[test]
fn held_kinds_list_each_kind_once_across_threads() {
    let gate = Arc::new(LocalActivity::default());
    let (ready, received) = mpsc::channel();
    let proceed = Arc::new(std::sync::Barrier::new(4));
    let mut workers = Vec::new();
    for kind in [
        ActivityKind::Scan,
        ActivityKind::Scan,
        ActivityKind::PlaybackRecord,
    ] {
        let other = Arc::clone(&gate);
        let ready = ready.clone();
        let proceed = Arc::clone(&proceed);
        workers.push(thread::spawn(move || {
            let _lease = other.enter(kind).unwrap();
            ready.send(()).unwrap();
            proceed.wait();
        }));
    }
    for _ in 0..3 {
        received.recv().unwrap();
    }
    assert_eq!(
        gate.held_kinds(),
        [ActivityKind::Scan, ActivityKind::PlaybackRecord]
    );
    proceed.wait();
    for worker in workers {
        worker.join().unwrap();
    }
    drop(ready);
    assert!(gate.held_kinds().is_empty());
}

#[test]
fn instances_are_independent() {
    let first = LocalActivity::default();
    let second = LocalActivity::default();
    let _closed = first.close().unwrap();
    assert!(second.enter(ActivityKind::Scan).is_ok());
}

#[test]
fn closure_wakes_waiting_exclusive_without_deadlocking_producer_join() {
    let gate = Arc::new(LocalActivity::default());
    let (admitted, ready) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let other = Arc::clone(&gate);
    let worker = thread::spawn(move || {
        let _lease = other.enter(ActivityKind::Scan).unwrap();
        admitted.send(()).unwrap();
        resume.recv().unwrap();
    });
    ready.recv().unwrap();
    let other = Arc::clone(&gate);
    let (done, result) = mpsc::channel();
    let exclusive = thread::spawn(move || done.send(other.exclusive().is_err()).unwrap());
    let closing = gate.close().unwrap();
    assert!(result.recv_timeout(Duration::from_secs(2)).unwrap());
    exclusive.join().unwrap();
    release.send(()).unwrap();
    closing.drain(Duration::from_secs(5));
    worker.join().unwrap();
}

#[test]
fn queued_exclusive_cannot_miss_a_complete_temporary_closure() {
    let gate = Arc::new(LocalActivity::default());
    let lease = gate.enter(ActivityKind::Scan).unwrap();
    let other = Arc::clone(&gate);
    let worker = thread::spawn(move || other.exclusive().is_err());
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while gate.lock().waiting_exclusive == 0 {
        assert!(std::time::Instant::now() < deadline);
        thread::yield_now();
    }
    // Keep the mutex through the entire closure pulse: the waiter cannot
    // observe `closed`, exactly as when it loses scheduling until reopening.
    {
        let mut state = gate.lock();
        state.closed = true;
        state.generation = state.generation.wrapping_add(1);
        state.closed = false;
        drop(state);
        gate.changed.notify_all();
    }
    drop(lease);
    assert!(worker.join().unwrap());
    assert!(gate.enter(ActivityKind::Scan).is_ok());
}

#[test]
fn queued_enter_cannot_miss_a_complete_temporary_closure() {
    let gate = Arc::new(LocalActivity::default());
    let lease = gate.exclusive().unwrap();
    let other = Arc::clone(&gate);
    let worker = thread::spawn(move || other.enter(ActivityKind::Scan).is_err());
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while gate.lock().waiting_shared == 0 {
        assert!(std::time::Instant::now() < deadline);
        thread::yield_now();
    }
    // Hold the mutex through the pulse so the queued reader sees only the
    // reopened state. Its captured generation must still reject the old work.
    {
        let mut state = gate.lock();
        state.closed = true;
        state.generation = state.generation.wrapping_add(1);
        state.closed = false;
        drop(state);
        gate.changed.notify_all();
    }
    drop(lease);
    assert!(worker.join().unwrap());
    assert!(gate.enter(ActivityKind::Scan).is_ok());
}

#[test]
fn drain_returns_once_holders_release_within_the_limit() {
    let gate = Arc::new(LocalActivity::default());
    let (admitted, ready) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let other = Arc::clone(&gate);
    let worker = thread::spawn(move || {
        let _lease = other.enter(ActivityKind::LocalWrite).unwrap();
        admitted.send(()).unwrap();
        resume.recv().unwrap();
    });
    ready.recv().unwrap();
    let closing = gate.close().unwrap();
    release.send(()).unwrap();
    assert_eq!(
        closing.drain(Duration::from_secs(5)),
        DrainOutcome::Released
    );
    worker.join().unwrap();
    assert!(gate.held_kinds().is_empty());
}

#[test]
fn drain_reports_the_kinds_still_held_when_it_times_out() {
    let guard = crate::logging::init_test_logger();
    let gate = Arc::new(LocalActivity::default());
    let (admitted, ready) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let other = Arc::clone(&gate);
    let worker = thread::spawn(move || {
        let _lease = other.enter(ActivityKind::Scan).unwrap();
        let _nested = other.enter(ActivityKind::LocalWrite).unwrap();
        admitted.send(()).unwrap();
        resume.recv().unwrap();
    });
    ready.recv().unwrap();
    let closing = gate.close().unwrap();
    let started = std::time::Instant::now();
    assert_eq!(
        closing.drain(Duration::from_millis(200)),
        DrainOutcome::TimedOut
    );
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(200),
        "drain returned early after {waited:?}"
    );
    assert_eq!(gate.held_kinds(), [ActivityKind::Scan]);
    release.send(()).unwrap();
    worker.join().unwrap();
    drop(closing);
    assert!(gate.held_kinds().is_empty());
    let joined = guard.drain_json().join("\n");
    assert!(joined.contains("drain_timeout"), "no timeout log: {joined}");
    assert!(joined.contains("Scan"), "log omits the held kind: {joined}");
    assert!(
        !joined.contains("LocalWrite"),
        "log names a nested kind: {joined}"
    );
}

#[test]
fn seal_after_one_drained_wait_never_waits_a_second_time() {
    let gate = Arc::new(LocalActivity::default());
    let (admitted, ready) = mpsc::channel();
    let other = Arc::clone(&gate);
    let worker = thread::spawn(move || {
        let _lease = other.enter(ActivityKind::Scan).unwrap();
        admitted.send(()).unwrap();
        thread::park();
    });
    ready.recv().unwrap();
    let closing = gate.close().unwrap();
    let started = std::time::Instant::now();
    assert_eq!(
        closing.drain(Duration::from_millis(100)),
        DrainOutcome::TimedOut
    );
    closing.seal_after_drain();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(gate.enter(ActivityKind::LocalWrite).is_err());
    drop(worker);
}

#[test]
fn seal_keeps_admission_closed_after_a_timed_out_drain() {
    let guard = crate::logging::init_test_logger();
    let gate = Arc::new(LocalActivity::default());
    let (admitted, ready) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let other = Arc::clone(&gate);
    let worker = thread::spawn(move || {
        let _lease = other.enter(ActivityKind::PlaybackRecord).unwrap();
        admitted.send(()).unwrap();
        resume.recv().unwrap();
    });
    ready.recv().unwrap();
    let closing = gate.close().unwrap();
    assert_eq!(
        closing.seal(Duration::from_millis(100)),
        DrainOutcome::TimedOut
    );
    // The late holder must not reopen what the exit sealed.
    release.send(()).unwrap();
    worker.join().unwrap();
    assert!(gate.enter(ActivityKind::Scan).is_err());
    assert!(gate.exclusive().is_err());
    drop(guard);
}
