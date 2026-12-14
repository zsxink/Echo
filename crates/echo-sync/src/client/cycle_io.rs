//! Keep admitted blocking I/O inside the lifetime of a cancellable peer cycle.

use std::convert::Infallible;
use std::future::Future;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

tokio::task_local! {
    static CYCLE: mpsc::Sender<Infallible>;
}

/// Run a peer cycle, then drain its blocking jobs, even if a cancellation
/// branch inside the cycle dropped their join handles.
///
/// The caller must await this outer future to completion. Independent cycles never wait on each other.
pub async fn drain_cycle_io<T>(cycle: impl Future<Output = T>) -> T {
    let (sender, mut drain) = mpsc::channel(1);
    let result = CYCLE.scope(sender, cycle).await;
    // No values can be sent. Closure means every admitted job has released
    // its sender, including jobs still queued when cancellation won.
    let _ = drain.recv().await;
    result
}

/// Spawn local I/O on the blocking pool. Capture the current cycle before
/// dispatch, as Tokio task locals do not propagate to blocking threads.
pub fn spawn_cycle_io<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
) -> JoinHandle<T> {
    let lease = CYCLE.try_with(Clone::clone).ok();
    tokio::task::spawn_blocking(move || {
        let _lease = lease;
        job()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_drains_admitted_writes_without_blocking_other_cycles() {
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        let (dropped, cancelled_branch) = tokio::sync::oneshot::channel();
        let cycle = tokio::spawn(drain_cycle_io(async move {
            let write = spawn_cycle_io(move || {
                started.send(()).unwrap();
                blocked
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
            });
            tokio::select! {
                _ = cancelled => dropped.send(()).unwrap(),
                _ = write => panic!("write finished before cancellation"),
            }
        }));
        ready.await.unwrap();
        cancel.send(()).unwrap();
        cancelled_branch.await.unwrap();
        drain_cycle_io(async {}).await;
        assert!(!cycle.is_finished());
        release.send(()).unwrap();
        cycle.await.unwrap();
    }
}
