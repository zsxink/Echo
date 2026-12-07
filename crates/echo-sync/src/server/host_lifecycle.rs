//! Close host admission and compensate unfinished pairing during teardown.

use std::sync::atomic::Ordering;

use crate::pairing::PairingError;

use super::HostApiState;

impl HostApiState {
    /// Close this host's admission and wake held requests before teardown.
    pub fn deactivate(&self) {
        self.active.store(false, Ordering::Release);
        self.notify_change();
    }

    /// Invalidate unfinished enrollments before stopping this host/root.
    ///
    /// # Errors
    /// Reports a failure to remove the exact unclaimed approval generation.
    pub fn cancel_pairing_requests(&self) -> Result<(), PairingError> {
        self.deactivate();
        let Some((registry, port)) = self.pairing.as_ref() else {
            return Ok(());
        };
        registry.cancel_all(port.as_ref())
    }
}
