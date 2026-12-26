//! The file-access guard that keeps one adapter from writing a root while
//! another holds it.

use std::sync::MutexGuard;

/// The permit that holds the root's advisory file lock.
///
/// The lock is held by the adapter's mutex for the whole lifetime of the
/// guard, so a second writer waits for the mutex rather than for the file
/// lock.
pub(super) struct AccessGuard<'a> {
    process: std::fs::File,
    // Rust drops fields in declaration order. Even if explicit unlock fails,
    // close the file before allowing another thread through the adapter gate.
    _thread: MutexGuard<'a, ()>,
}

impl<'a> AccessGuard<'a> {
    /// Take the permit for the locked file.
    pub(super) const fn new(process: std::fs::File, thread: MutexGuard<'a, ()>) -> Self {
        Self {
            process,
            _thread: thread,
        }
    }

    /// Duplicate the locked file's handle.
    ///
    /// A concurrent process spawn can inherit an open file description before
    /// its close-on-exec runs. That inherited handle is not a write permit,
    /// and a test needs it to prove the permit is released anyway.
    #[cfg(test)]
    pub(super) fn try_clone_process(&self) -> std::io::Result<std::fs::File> {
        self.process.try_clone()
    }
}

impl Drop for AccessGuard<'_> {
    fn drop(&mut self) {
        // Release the permit while the adapter mutex is still held. Closing
        // just this handle can leave flock alive in a concurrently spawned
        // child's inherited file description until its close-on-exec runs.
        // Drop cannot report cleanup errors; closing the file remains the
        // fallback and a failed unlock can only keep future writers excluded.
        let _ = fs2::FileExt::unlock(&self.process);
    }
}
