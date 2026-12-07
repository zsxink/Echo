//! Track host compensation independently of the control command that started it.

use super::control_wait::ControlDeadline;
use super::{thread, SyncRuntime, SyncRuntimeError};

impl SyncRuntime {
    pub(super) fn ensure_session_not_fenced(&self) -> Result<(), SyncRuntimeError> {
        let fenced = self
            .inner
            .lock()
            .map_err(|_| SyncRuntimeError::WorkerFailed)?
            .session_fenced;
        if fenced {
            return Err(SyncRuntimeError::Busy);
        }
        Ok(())
    }

    pub(super) fn close_host_admission(&self) -> Result<(), SyncRuntimeError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| SyncRuntimeError::WorkerFailed)?;
        if let Some(api) = inner.pairing_api.clone() {
            inner.session_fenced = true;
            drop(inner);
            api.deactivate();
        }
        Ok(())
    }

    // The transition guard is held by the caller. On timeout, leave the
    // worker and old API in place so no new session can replace either.
    pub(super) fn finish_pairing_cleanup(
        &self,
        deadline: ControlDeadline,
    ) -> Result<(), SyncRuntimeError> {
        let worker = loop {
            {
                let mut inner = self
                    .inner
                    .lock()
                    .map_err(|_| SyncRuntimeError::WorkerFailed)?;
                if inner.pairing_cleanup.is_none() {
                    let Some(api) = inner.pairing_api.clone() else {
                        return Ok(());
                    };
                    let worker = thread::Builder::new()
                        .name("echo-lan-pairing-cleanup".into())
                        .spawn(move || api.cancel_pairing_requests())
                        .map_err(|_| SyncRuntimeError::WorkerFailed)?;
                    inner.pairing_cleanup = Some(worker);
                }
                if let Some(worker) = inner.pairing_cleanup.take_if(|worker| worker.is_finished()) {
                    break worker;
                }
            }
            deadline.wait()?;
        };
        // Compensation errors keep the registry, which still holds the
        // failed request's exact generation for the next stop attempt.
        worker
            .join()
            .map_err(|_| SyncRuntimeError::WorkerFailed)?
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        self.inner
            .lock()
            .map_err(|_| SyncRuntimeError::WorkerFailed)?
            .pairing_api = None;
        Ok(())
    }
}
