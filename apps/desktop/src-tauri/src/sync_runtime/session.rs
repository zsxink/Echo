//! Starting/stopping the host listener and the peer runtime, restoring saved sessions.

#[allow(clippy::wildcard_imports)]
use super::*;

impl SyncRuntime {
    pub fn host_start(&self, address: &str) -> Result<SyncStatus, SyncRuntimeError> {
        let address = selected_lan_address(address)?;
        let _transition = self.running_transition()?;
        self.start_host_locked(address)
    }

    pub(super) fn start_host_locked(
        &self,
        address: IpAddr,
    ) -> Result<SyncStatus, SyncRuntimeError> {
        self.start_host_for_attempt(address, None)
    }

    pub(super) fn start_host_for_attempt(
        &self,
        address: IpAddr,
        attempt: Option<pairing::RestoreAttempt>,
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
        let host = provisioner.host(root)?;
        self.validate_provisioned_session(root, attempt)?;
        // Serialize listener creation with cancellation, never holding the
        // generation lock over provisioning or waiting for a worker to exit.
        let permit = self.restore_admission(attempt)?;
        let (listener, socket, advertisement) = bind_host(address, &host)?;
        drop(permit);
        let executor = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|_| SyncRuntimeError::WorkerFailed)?;
        let (stop, stopped) = oneshot::channel();
        let (admit, admitted) = oneshot::channel();
        let (ready, readiness) = std::sync::mpsc::sync_channel(1);
        let state = Arc::clone(&self.inner);
        let binding = host.binding;
        let pairing_api = host.api.clone();
        let host_certificate_der = host.certificate_der.clone();
        let worker = thread::Builder::new().name("echo-lan-host".into()).spawn(move || {
            executor.block_on(async move {
                let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                    let _ = ready.send(false);
                    return;
                };
                if ready.send(true).is_err() || admitted.await.is_err() {
                    return;
                }
                tokio::select! {
                    _ = stopped => {},
                    result = serve_tls(listener, host.tls, host_router(host.api)) => {
                        if result.is_err() {
                            let mut inner = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            inner.status.state = SyncState::Failed;
                            inner.status.catalog_changed = false;
                            inner.status.last_error = Some(SyncRuntimeError::WorkerFailed.message_key().into());
                            inner.status.event_sequence += 1;
                        }
                    }
                }
            });
            // Dropping the dedicated executor cancels its TLS connections and
            // waits for every in-flight blocking Core transaction/publication.
            // Stop returns only after that durable work has converged.
            // Discovery teardown can block on the daemon. Keep that wait
            // inside the same worker deadline as listener shutdown.
            drop(advertisement);
            drop(executor);
        }).map_err(|_| SyncRuntimeError::WorkerFailed)?;
        let host_worker = HostWorker {
            stop: Some(stop),
            thread: Some(worker),
        };
        if readiness.recv() != Ok(true) {
            return Err(SyncRuntimeError::WorkerFailed);
        }
        let mut admission = match self.admit_session(
            root,
            binding,
            SyncRole::Host,
            format!("https://{socket}"),
            attempt,
        ) {
            Ok(admission) => admission,
            Err(error) => {
                drop(admit);
                return Err(error);
            }
        };
        admission.inner.host = Some(host_worker);
        admission.inner.host_address = Some(address);
        admission.inner.pairing_api = Some(pairing_api);
        admission.inner.host_certificate_der = Some(host_certificate_der);
        let _ = admit.send(());
        let result = self.start_sync_loop_locked(SyncRole::Host, &mut admission.inner);
        drop(admission);
        if let Err(error) = result {
            let _ = self.stop_inner();
            return Err(error);
        }
        Ok(self.status())
    }
}

fn bind_host(
    address: IpAddr,
    host: &ProvisionedHost,
) -> Result<(TcpListener, SocketAddr, LanDiscovery), SyncRuntimeError> {
    let listener = TcpListener::bind(SocketAddr::new(address, SYNC_PORT))
        .map_err(|_| SyncRuntimeError::BindFailed)?;
    listener
        .set_nonblocking(true)
        .map_err(|_| SyncRuntimeError::BindFailed)?;
    let socket = listener
        .local_addr()
        .map_err(|_| SyncRuntimeError::BindFailed)?;
    let advertisement = LanDiscovery::advertise(
        &host.advertisement_name,
        "echo-host.local.",
        address,
        socket.port(),
        &host.device_id,
        echo_sync::protocol::PROTOCOL_VERSION,
    )
    .map_err(|_| SyncRuntimeError::DiscoveryFailed)?;
    Ok((listener, socket, advertisement))
}
