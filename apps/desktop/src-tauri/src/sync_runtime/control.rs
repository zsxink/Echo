//! Pause/resume/stop, error reporting, immediate sync, device revocation, pairing invitations.

use super::pairing::RestoreAttempt;
#[allow(clippy::wildcard_imports)]
use super::*;

/// The generation and session are locked together only for producer admission.
/// Provisioning, SQLite, readiness waits and worker teardown run outside it.
pub(super) struct SessionAdmission<'a> {
    pub(super) inner: std::sync::MutexGuard<'a, Inner>,
    _generation: Option<std::sync::MutexGuard<'a, RestoreRetryState>>,
}

impl SyncRuntime {
    pub fn local_sync_device_id(&self) -> echo_core::domain::sync::DeviceId {
        echo_core::domain::sync::DeviceId::from_uuid(self.database.current_device_id().as_uuid())
    }

    pub fn authorized_sync_peers(&self) -> Result<Vec<SyncPeer>, SyncRuntimeError> {
        if self.status().role != SyncRole::Host {
            return Err(SyncRuntimeError::Unconfigured);
        }
        self.database
            .authorized_sync_peers()
            .map(|peers| {
                peers
                    .into_iter()
                    .map(|(device_id, display_name)| SyncPeer {
                        device_id: device_id.as_uuid().to_string(),
                        display_name,
                    })
                    .collect()
            })
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)
    }

    pub fn complete_peer_pairing(
        &self,
        host: &PairingHostDescriptor,
        endpoint: &str,
        grant: &PairingGrantDto,
    ) -> Result<SyncStatus, SyncRuntimeError> {
        let _transition = self.running_transition()?;
        if self.status().enabled {
            return Err(SyncRuntimeError::Busy);
        }
        let provisioner = self
            .provisioner
            .as_ref()
            .ok_or(SyncRuntimeError::Unconfigured)?;
        let root = self.active_root()?;
        if Some(root) != self.active_root().ok() {
            return Err(SyncRuntimeError::LibraryUnavailable);
        }
        provisioner.complete_peer_pairing(root, host, endpoint, grant)?;
        self.start_peer_locked()
    }

    pub(super) fn start_peer_locked(&self) -> Result<SyncStatus, SyncRuntimeError> {
        self.start_peer_for_attempt(None)
    }

    pub(super) fn start_peer_for_attempt(
        &self,
        attempt: Option<RestoreAttempt>,
    ) -> Result<SyncStatus, SyncRuntimeError> {
        self.ensure_running()?;
        if self.status().enabled {
            return Err(SyncRuntimeError::Busy);
        }
        let provisioner = self
            .provisioner
            .as_ref()
            .ok_or(SyncRuntimeError::Unconfigured)?;
        let root = self.active_root()?;
        self.prepare_session_start(root, attempt)?;
        let peer = provisioner.peer(root)?;
        self.validate_provisioned_session(root, attempt)?;
        let mut admission =
            self.admit_session(root, peer.binding, SyncRole::Peer, peer.address, attempt)?;
        // A successful pairing must begin synchronization immediately. The
        // previous auto_sync gate defaulted to false for a fresh runtime, so a
        // newly paired peer could remain "connected" without ever syncing.
        let result = self.start_sync_loop_locked(SyncRole::Peer, &mut admission.inner);
        if result.is_err() {
            admission.inner.reset_stopped_session();
        }
        drop(admission);
        result?;
        Ok(self.status())
    }

    pub fn stop(&self) -> Result<SyncStatus, SyncRuntimeError> {
        // Fence before the transition: an in-flight background restoration
        // holds that lock while it provisions, and it has to observe the fence
        // before it publishes a session the user just ended.
        //
        // Note: `Stopped` only records the user's explicit intent; it does not
        // block local library writes (favourites, play statistics, etc.). Those
        // remain durable machine-local writes regardless of the sync intent,
        // as they are persisted to the directory and SQLite independently of the
        // synchronisation path. `enabled` → `stopped` only suspends outbound
        // sync; existing directory commits are preserved and will be resumed
        // when sync is re-enabled.
        self.fence_restore_attempts();
        let _transition = self
            .transition
            .lock()
            .map_err(|_| SyncRuntimeError::WorkerFailed)?;
        self.cancel_restore_retry();
        if self
            .database
            .current_sync_configuration()
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
            .is_some()
        {
            self.persist_session_intent(SyncSessionIntent::Stopped)?;
        }
        if self.status().enabled {
            self.stop_inner()?;
        }
        tracing::info!(target: "echo_desktop::sync", operation = "sync_stop",
            "network sync stopped; local durable library writes remain enabled");
        Ok(self.status())
    }

    pub fn resume(&self) -> Result<SyncStatus, SyncRuntimeError> {
        let _transition = self.running_transition()?;
        let status = self.status();
        if status.state != SyncState::Paused {
            return Err(SyncRuntimeError::Busy);
        }
        let (root, address, role, resume_sync) = {
            let inner = self
                .inner
                .lock()
                .map_err(|_| SyncRuntimeError::WorkerFailed)?;
            (inner.root, inner.host_address, status.role, inner.auto_sync)
        };
        if Some(self.active_root()?) != root {
            self.stop_inner()?;
            return Err(SyncRuntimeError::LibraryUnavailable);
        }
        self.stop_inner()?;
        let result = if role == SyncRole::Host {
            let address = address.ok_or(SyncRuntimeError::InvalidAddress)?;
            self.persist_session_intent(SyncSessionIntent::Enabled)?;
            self.start_host_locked(address)
        } else {
            self.start_peer_locked()
        };
        if resume_sync && role == SyncRole::Peer {
            self.start_sync_loop(SyncRole::Peer)?;
        }
        result
    }

    pub fn report_error(&self, error: SyncRuntimeError) -> SyncStatus {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !inner.status.enabled {
            inner.status.state = SyncState::Failed;
        }
        inner.status.catalog_changed = false;
        inner.status.last_error = Some(error.message_key().into());
        inner.status.event_sequence += 1;
        inner.status.clone()
    }

    pub fn revoke_device(&self, device_id: &str) -> Result<(), SyncRuntimeError> {
        let _transition = self.running_transition()?;
        if self.status().role != SyncRole::Host {
            return Err(SyncRuntimeError::Unconfigured);
        }
        self.provisioner
            .as_ref()
            .ok_or(SyncRuntimeError::Unconfigured)?
            .revoke_device(device_id)
    }

    pub fn create_pairing_invitation(&self) -> Result<PairingInvitation, SyncRuntimeError> {
        let (api, certificate) = {
            let inner = self
                .inner
                .lock()
                .map_err(|_| SyncRuntimeError::WorkerFailed)?;
            (
                inner
                    .pairing_api
                    .clone()
                    .ok_or(SyncRuntimeError::Unconfigured)?,
                inner
                    .host_certificate_der
                    .clone()
                    .ok_or(SyncRuntimeError::Unconfigured)?,
            )
        };
        let host_device = echo_core::domain::sync::DeviceId::from_uuid(
            self.database.current_device_id().as_uuid(),
        );
        api.create_pairing_invitation(host_device, certificate, Duration::from_secs(600))
            .map_err(map_pairing_error)
    }
}

impl SyncRuntime {
    pub(super) fn active_root(&self) -> Result<LibraryRootId, SyncRuntimeError> {
        self.database
            .active_root()
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
            .map(|root| root.id())
            .ok_or(SyncRuntimeError::LibraryUnavailable)
    }

    pub(super) fn prepare_session_start(
        &self,
        root: LibraryRootId,
        attempt: Option<RestoreAttempt>,
    ) -> Result<(), SyncRuntimeError> {
        if let Some(attempt) = attempt {
            if attempt.root != root || !self.restore_retry_is_current(attempt.generation, root) {
                return Err(SyncRuntimeError::Busy);
            }
            return Ok(());
        }
        self.persist_enabled_intent_before_provisioning()
    }

    pub(super) fn validate_provisioned_session(
        &self,
        root: LibraryRootId,
        attempt: Option<RestoreAttempt>,
    ) -> Result<(), SyncRuntimeError> {
        self.ensure_running()?;
        if self.active_root()? != root {
            return Err(SyncRuntimeError::LibraryUnavailable);
        }
        // A saved restore observes intent and must never re-enable an intent
        // changed during provisioning. An explicit start can create a binding.
        if attempt.is_some() {
            return self.prepare_session_start(root, attempt);
        }
        self.persist_session_intent(SyncSessionIntent::Enabled)
    }

    pub(super) fn restore_admission(
        &self,
        attempt: Option<RestoreAttempt>,
    ) -> Result<Option<std::sync::MutexGuard<'_, RestoreRetryState>>, SyncRuntimeError> {
        let guard = if let Some(attempt) = attempt {
            let retry = self
                .restore_retry
                .lock()
                .map_err(|_| SyncRuntimeError::WorkerFailed)?;
            if retry.generation.load(Ordering::Acquire) != attempt.generation {
                return Err(SyncRuntimeError::Busy);
            }
            Some(retry)
        } else {
            None
        };
        self.ensure_running()?;
        Ok(guard)
    }

    pub(super) fn admit_session(
        &self,
        root: LibraryRootId,
        binding: SyncBinding,
        role: SyncRole,
        address: String,
        attempt: Option<RestoreAttempt>,
    ) -> Result<SessionAdmission<'_>, SyncRuntimeError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| SyncRuntimeError::WorkerFailed)?;
        // Exit checks these same producer slots under this lock. A late
        // provisioner can never publish a session after that final sweep.
        let generation = self.restore_admission(attempt)?;
        inner.status.restore_attempts = None;
        inner.status.restore_exhausted = false;
        inner.status.session_id += 1;
        inner.status.event_sequence += 1;
        inner.status.enabled = true;
        inner.status.role = role;
        inner.status.state = if role == SyncRole::Host {
            SyncState::Hosting
        } else {
            SyncState::Connected
        };
        inner.status.library_id = Some(binding.library_id.as_uuid().to_string());
        inner.status.local_root = Some(root.as_uuid().to_string());
        inner.status.address = Some(address);
        inner.status.last_error = None;
        inner.status.catalog_changed = false;
        SyncProgress::default().apply(&mut inner.status);
        inner.root = Some(root);
        inner.session_fenced = false;
        Ok(SessionAdmission {
            inner,
            _generation: generation,
        })
    }

    pub(super) fn change_state(&self, state: SyncState, error: Option<String>) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.status.state = state;
        inner.status.last_error = error;
        inner.status.catalog_changed = false;
        inner.status.event_sequence += 1;
    }
}

pub(super) fn jittered_retry_delay(base: Duration) -> Duration {
    use std::time::{SystemTime, UNIX_EPOCH};
    let jitter = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos()
        % 400_001;
    let factor_per_million = 800_000 + u64::from(jitter);
    Duration::from_nanos(
        u64::try_from(
            (base.as_nanos() * u128::from(factor_per_million) / 1_000_000)
                .min(u128::from(u64::MAX)),
        )
        .unwrap_or(u64::MAX),
    )
}

pub(super) fn wait_for_sync_wakeup(
    wakeups: &mpsc::Receiver<()>,
    delay: Duration,
    suppress_early_retry: bool,
    stop: &AtomicBool,
) -> bool {
    let deadline = Instant::now() + delay;
    loop {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return true;
        };
        match wakeups.recv_timeout(remaining) {
            Ok(()) => {
                while wakeups.try_recv().is_ok() {}
                if stop.load(Ordering::Acquire) {
                    return false;
                }
                if !suppress_early_retry {
                    return true;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => return true,
            Err(mpsc::RecvTimeoutError::Disconnected) => return false,
        }
    }
}

pub(super) const fn map_pairing_error(error: PairingError) -> SyncRuntimeError {
    match error {
        PairingError::Capacity | PairingError::Pending => SyncRuntimeError::Busy,
        PairingError::InvalidRequest | PairingError::ProtocolMismatch => {
            SyncRuntimeError::InvalidAddress
        }
        PairingError::UnsupportedVersion => SyncRuntimeError::PairingProtocolFailed,
        PairingError::Unavailable | PairingError::ProvisioningUnavailable => {
            SyncRuntimeError::Unconfigured
        }
    }
}
