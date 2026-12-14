//! LAN peer synchronization cycle methods split from the former monolithic
//! `sync_provisioner.rs`: pull host changes, peer library merge and the
//! incremental sync cycle.

#[allow(clippy::wildcard_imports)] // 拆分自单文件：继承父模块导入域
use super::*;

use echo_sync::client::PushAnchor;
use echo_sync::protocol::CommitPageDto;
use echo_sync::replica::{next_push_batch, push_prepared_batch, ReplicaSyncError};

const PEER_PUSH_BATCH_SIZE: usize = 64;

pub(super) fn load_peer_identity(
    binding: SyncBinding,
    root: LibraryRootId,
    device: DeviceId,
) -> Result<PeerIdentity, SyncRuntimeError> {
    let stored = OsSecureStore
        .get(&peer_identity_handle(binding, root)?)
        .map_err(|_| SyncRuntimeError::Unconfigured)?;
    let identity: PeerIdentity =
        serde_json::from_slice(stored.expose()).map_err(|_| SyncRuntimeError::Unconfigured)?;
    if identity.binding != binding || identity.local_root != root || identity.local_device != device
    {
        return Err(SyncRuntimeError::Unconfigured);
    }
    validate_peer_endpoint(&identity.endpoint)?;
    Ok(identity)
}

/// Drop the binding's transfer partition only after a fully successful merge
/// cycle. A failed or cancelled cycle keeps the checkpoint, `.part` and
/// verified `.blob` files so the next cycle resumes instead of re-downloading
/// every confirmed chunk. Explicit detach and rebind keep their own cleanup
/// paths.
pub(super) fn finish_peer_transfer(
    result: Result<(), SyncRuntimeError>,
    resources: &FileResourceStore,
    binding: SyncBinding,
) -> Result<(), SyncRuntimeError> {
    if result.is_ok() {
        if let Err(error) = resources.clear_binding(binding) {
            tracing::warn!(
                target: "echo_desktop::sync",
                %error,
                "peer sync transfer cache cleanup failed"
            );
        }
    }
    result
}

impl NativeSyncProvisioner {
    pub(super) fn synchronize_peer(
        &self,
        root: LibraryRootId,
        binding: SyncBinding,
        device: DeviceId,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<(), SyncRuntimeError> {
        if cancelled.load(Ordering::Acquire) {
            return Err(SyncRuntimeError::Busy);
        }
        let identity = load_peer_identity(binding, root, device)?;
        let transport = self.peer_transport(&identity)?;
        let peer = ProvisionedPeer {
            binding: identity.binding,
            address: identity.endpoint,
            host_device_id: identity.host_device,
        };
        let library = self
            .database
            .by_id(root)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
            .ok_or(SyncRuntimeError::LibraryUnavailable)?;
        if !library.is_active() || library.availability() != RootAvailability::Available {
            return Err(SyncRuntimeError::LibraryUnavailable);
        }
        // The cache is for received resources only. Local media remains in its
        // authoritative library and is opened directly when upload chunks are
        // requested.
        let resources = self.local_resource_store(peer.binding)?;
        let endpoint = Url::parse(&peer.address).map_err(|_| SyncRuntimeError::InvalidAddress)?;
        let client = Arc::clone(&transport.client);
        let result = transport
            .runtime
            .block_on(echo_sync::client::drain_cycle_io(async {
                tokio::select! {
                    biased;
                    () = wait_for_sync_cancel(Arc::clone(cancelled)) => Err(SyncRuntimeError::Busy),
                    result = async {
                        self.merge_peer_library(&client, &peer, &endpoint, &resources, root).await
                    } => result,
                }
            }));
        let result = finish_peer_transfer(result, resources.as_ref(), peer.binding);
        self.uploaded_resources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&peer.binding);
        result
    }

    /// Register this provisioner's own sync wake-up signal on first use and
    /// return its notifier. The writer actor fans wakeups out to every
    /// listener, so this never consumes the runtime loop's hints.
    pub(super) fn local_wake_notify(&self) -> Arc<tokio::sync::Notify> {
        let mut channel = self
            .local_wakes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if channel.is_none() {
            let pending = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let notify = Arc::new(tokio::sync::Notify::new());
            let callback_pending = Arc::clone(&pending);
            let callback_notify = Arc::clone(&notify);
            let callback: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                callback_pending.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                callback_notify.notify_one();
            });
            self.database
                .register_sync_wake_callback(Arc::clone(&callback));
            *channel = Some(LocalWakeChannel {
                pending,
                notify,
                _callback: callback,
            });
        }
        channel.as_ref().map_or_else(
            || Arc::new(tokio::sync::Notify::new()),
            |entry| Arc::clone(&entry.notify),
        )
    }

    /// Consume queued wakeups; `true` when at least one was pending.
    pub(super) fn take_local_wake(&self) -> bool {
        self.local_wake_notify();
        self.local_wakes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|entry| entry.pending.swap(0, std::sync::atomic::Ordering::SeqCst) != 0)
    }

    pub(super) async fn merge_peer_library(
        &self,
        client: &LanClient,
        peer: &ProvisionedPeer,
        endpoint: &Url,
        resources: &Arc<FileResourceStore>,
        root: LibraryRootId,
    ) -> Result<(), SyncRuntimeError> {
        self.enroll_peer_snapshot(client, peer, endpoint).await?;
        self.cleanup_staging_in_background(root).await;
        let checkpoint = self
            .database
            .replica_checkpoint(peer.host_device_id)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        self.recover_saved_sync_state(
            root,
            DeviceId::from_uuid(self.database.current_device_id().as_uuid()),
            echo_core::domain::library::durability::RecoverySessionRole::Replica,
            checkpoint,
        )?;
        let queue = ScopedLocalQueue {
            database: self.database.as_ref(),
            root,
        };
        // Catch up before selecting local work. This also retires mutations
        // already published by the host before a lost response or disconnect.
        let mut checkpoint = self
            .pull_host_changes(client, peer, endpoint, &queue)
            .await?;
        let mut previous_attempt: Option<(MutationId, CommitCheckpoint, bool)> = None;
        let mut published_before_push = false;
        loop {
            let candidates =
                next_push_batch(&queue, PEER_PUSH_BATCH_SIZE).map_err(map_replica_sync_error)?;
            let Some(first) = candidates.first() else {
                break;
            };
            let retrying_reanchor = match previous_attempt {
                Some((head, before, can_retry))
                    if head == first.candidate.mutation_id && before == checkpoint =>
                {
                    if !can_retry {
                        tracing::warn!(
                            target: "echo_desktop::sync",
                            mutation_id = ?first.candidate.mutation_id,
                            origin_device_id = ?first.candidate.origin_device_id,
                            origin_seq = first.candidate.origin_seq,
                            previous_mutation_id = ?first.candidate.previous_mutation_id,
                            host_checkpoint = checkpoint.sequence.as_u64(),
                            "peer sync made no progress; host did not accept the pending mutation"
                        );
                        return Err(SyncRuntimeError::SyncPredecessorPending);
                    }
                    true
                }
                _ => false,
            };
            if !published_before_push {
                match self
                    .publish_remote_resources(client, peer, endpoint, root, resources)
                    .await
                {
                    Ok(()) | Err(SyncRuntimeError::SyncResourceUnavailable) => (),
                    Err(error) => return Err(error),
                }
                published_before_push = true;
            }

            // Use one immutable selection for upload and push. Concurrent
            // local writes become eligible only after their resources are staged.
            self.upload_resources_for(client, peer, endpoint, root, &candidates)
                .await?;
            let report = push_prepared_batch(
                client,
                endpoint,
                peer.binding,
                &queue,
                &candidates,
                // Offer the checkpoint this cycle already holds so the host may
                // answer with the page it published while confirming the batch.
                Some(PushAnchor::new(
                    &checkpoint,
                    echo_sync::protocol::MAX_PAGE_SIZE,
                )),
            )
            .await
            .map_err(map_replica_sync_error)?;
            self.confirm_snapshot_receipts(
                root,
                peer.host_device_id,
                checkpoint,
                report.snapshot_receipts,
            )
            .await?;
            previous_attempt = Some((
                first.candidate.mutation_id,
                checkpoint,
                report.origin_reanchored && !retrying_reanchor,
            ));
            checkpoint = self
                .pull_host_changes_from(client, peer, endpoint, &queue, report.page)
                .await?;
        }
        // Report once after all contiguous pages have passed the durable local
        // apply boundary, even on a download-only cycle. Media availability
        // has its own completion state and must not delay this checkpoint.
        client
            .report_applied_checkpoint(endpoint, checkpoint)
            .await
            .map_err(map_sync_client_error)?;
        let publication = self
            .publish_remote_resources(client, peer, endpoint, root, resources)
            .await;
        self.reconcile_remote_delete_isolations(root);
        publication
    }

    async fn confirm_snapshot_receipts(
        &self,
        root: LibraryRootId,
        host: DeviceId,
        checkpoint: CommitCheckpoint,
        receipts: Vec<echo_core::application::ports::SnapshotMutationReceipt>,
    ) -> Result<(), SyncRuntimeError> {
        if !receipts.is_empty() {
            let database = Arc::clone(&self.database);
            let catalog = Arc::clone(&self.pending_catalog_changed);
            let scan_deps = Arc::clone(&self.scan_deps);
            echo_sync::client::spawn_cycle_io(move || {
                PreparedRemoteApply {
                    database: &database,
                    scan_deps: &scan_deps,
                    root,
                    host,
                    catalog_changed: &catalog,
                }
                .confirm_snapshot_receipts(host, checkpoint, receipts)
            })
            .await
            .map_err(|_| SyncRuntimeError::WorkerFailed)?
            .map_err(|error| map_replica_sync_error(ReplicaSyncError::Core(error)))?;
        }
        Ok(())
    }

    /// Apply every published host page. Catalog pages are staged immediately:
    /// Core persists the objects, their shared manifests and the cursor in one
    /// transaction, and materializes confirmed songs as unavailable. Media is
    /// attached afterwards from those durable manifests
    /// (`publish_remote_resources`), so a slow or stalled transfer can never
    /// park an object update behind it — the guarantee the "对象先于媒体到达"
    /// scenario requires, and the order snapshot enrollment already uses.
    pub(super) async fn pull_host_changes(
        &self,
        client: &LanClient,
        peer: &ProvisionedPeer,
        endpoint: &Url,
        queue: &ScopedLocalQueue<'_>,
    ) -> Result<CommitCheckpoint, SyncRuntimeError> {
        self.pull_host_changes_from(client, peer, endpoint, queue, None)
            .await
    }

    async fn pull_host_changes_from(
        &self,
        client: &LanClient,
        peer: &ProvisionedPeer,
        endpoint: &Url,
        queue: &ScopedLocalQueue<'_>,
        ack_page: Option<(CommitPageDto, bool)>,
    ) -> Result<CommitCheckpoint, SyncRuntimeError> {
        let mut checkpoint = queue
            .replica_checkpoint(peer.host_device_id)
            .map_err(|_| SyncRuntimeError::SyncLocalStateFailed)?;
        if checkpoint.binding != peer.binding {
            return Err(SyncRuntimeError::SyncBindingMismatch);
        }
        // The ACK page belongs to this push. Keep it out of the shared watch
        // cache and consume it only if the durable checkpoint still matches.
        let mut ack_page = ack_page.filter(|(page, _)| page_follows(page, checkpoint));
        loop {
            let ready = ack_page
                .take()
                .or_else(|| self.take_watched_host_page(peer, &checkpoint));
            let (page, has_more) = if let Some(watched) = ready {
                watched
            } else {
                let result = client
                    .pull_commits_with_more(
                        endpoint,
                        checkpoint.sequence.as_u64(),
                        checkpoint.digest,
                        echo_sync::protocol::MAX_PAGE_SIZE,
                        Duration::ZERO,
                    )
                    .await;
                match result {
                    Ok(value) => value,
                    Err(error) if snapshot_required_error(&error) => {
                        // The host proved the old anchor is part of its
                        // reclaimed prefix. Rebuild the durable checkpoint
                        // from a fresh snapshot, then resume incrementally
                        // from the newly persisted checkpoint. If this
                        // fails, the old cursor remains untouched and the
                        // next cycle retries the same path.
                        self.rebootstrap_peer_snapshot(client, peer, endpoint, queue.root)
                            .await?;
                        checkpoint = queue
                            .replica_checkpoint(peer.host_device_id)
                            .map_err(|_| SyncRuntimeError::SyncLocalStateFailed)?;
                        if checkpoint.binding != peer.binding {
                            return Err(SyncRuntimeError::SyncBindingMismatch);
                        }
                        continue;
                    }
                    Err(error) => return Err(map_sync_client_error(error)),
                }
            };
            if page.binding != peer.binding {
                return Err(SyncRuntimeError::SyncBindingMismatch);
            }
            if page.entries.is_empty() {
                return Ok(checkpoint);
            }
            let database = Arc::clone(&self.database);
            let scan_deps = Arc::clone(&self.scan_deps);
            let catalog_changed = Arc::clone(&self.pending_catalog_changed);
            let host = peer.host_device_id;
            let root = queue.root;
            // Directory recovery, validation and fsync can outlive an idle
            // HTTP connection. Keep the executor polling its transport tasks
            // while the writer completes the page before requesting the next.
            let applied = echo_sync::client::spawn_cycle_io(move || {
                let prepared = PreparedRemoteApply {
                    database: database.as_ref(),
                    scan_deps: &scan_deps,
                    root,
                    host,
                    catalog_changed: &catalog_changed,
                };
                LanClient::apply_commit_page(&page, host, &prepared)
            })
            .await
            .map_err(|_| SyncRuntimeError::WorkerFailed)?
            .map_err(map_sync_client_error)?;
            checkpoint.sequence = applied.sequence;
            checkpoint.digest = applied.digest;
            if !has_more {
                return Ok(checkpoint);
            }
        }
    }

    /// Hold one long-poll against an already provisioned host until it
    /// publishes, a local write queues work, the budget elapses, or
    /// cancellation is requested. Only the peer role watches: a host has
    /// nothing remote to discover. The page is a change detector — the next
    /// cycle's catch-up pull applies what the host published.
    pub(super) async fn watch_peer_commits(
        &self,
        client: &LanClient,
        peer: &ProvisionedPeer,
        root: LibraryRootId,
        cancelled: Arc<AtomicBool>,
        wait: Duration,
    ) -> Result<WatchOutcome, SyncRuntimeError> {
        let queue = ScopedLocalQueue {
            database: self.database.as_ref(),
            root,
        };
        let checkpoint = queue
            .replica_checkpoint(peer.host_device_id)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        if checkpoint.binding != peer.binding {
            return Err(SyncRuntimeError::LibraryUnavailable);
        }
        // A local write that committed before the watch started is work too:
        // consume it now instead of holding the connection for the budget.
        let local_wake = self.local_wake_notify();
        if self.take_local_wake() {
            return Ok(WatchOutcome::LocalWrite);
        }
        let endpoint = Url::parse(&peer.address).map_err(|_| SyncRuntimeError::InvalidAddress)?;
        // Ask for a full page, not a one-entry probe: the page this watch
        // receives is the next cycle's first catch-up page, so the commits are
        // fetched once instead of twice.
        let mut watch = Box::pin(client.pull_commits_with_more(
            &endpoint,
            checkpoint.sequence.as_u64(),
            checkpoint.digest,
            echo_sync::protocol::MAX_PAGE_SIZE,
            wait,
        ));
        let started = Instant::now();
        loop {
            tokio::select! {
                biased;
                () = wait_for_sync_cancel(Arc::clone(&cancelled)) => {
                    return Err(SyncRuntimeError::Busy);
                }
                () = local_wake.notified() => {
                    // The counter, not the notifier, decides whether work is
                    // pending: a notifier permit can outlive its wake-up.
                    if self.take_local_wake() {
                        return Ok(WatchOutcome::LocalWrite);
                    }
                }
                page = &mut watch => {
                    let (page, more) = match page {
                        Ok(value) => value,
                        Err(error) if snapshot_required_error(&error) => {
                            // Let the next cycle perform the durable
                            // re-bootstrap; a watch must not tear down the
                            // loop or report the host as unreachable.
                            return Ok(WatchOutcome::Advanced);
                        }
                        Err(error) => return Err(map_sync_client_error(error)),
                    };
                    if page.binding != peer.binding {
                        return Err(SyncRuntimeError::SyncBindingMismatch);
                    }
                    if page.entries.is_empty() && started.elapsed() < wait / 2 {
                        // The host answered long before the budget: it does not
                        // hold the page. Report the missing capability so the
                        // caller returns to plain polling instead of
                        // re-issuing immediately.
                        return Ok(WatchOutcome::Unsupported);
                    }
                    if page.entries.is_empty() {
                        return Ok(WatchOutcome::BudgetElapsed);
                    }
                    self.remember_watched_host_page(WatchedHostPage {
                        binding: page.binding,
                        page,
                        more,
                    });
                    return Ok(WatchOutcome::Advanced);
                }
            }
        }
    }

    /// Keep the page a held watch received for the next cycle's catch-up.
    ///
    /// Only the newest page is retained: an earlier watch's page is always
    /// behind whatever the next cycle's checkpoint turns out to be.
    pub(super) fn remember_watched_host_page(&self, watched: WatchedHostPage) {
        *self
            .watched_host_page
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(watched);
    }

    /// Take the watched page when it still starts exactly at `checkpoint`.
    ///
    /// A page fetched against an older anchor is dropped rather than applied:
    /// the host would have to serve it again anyway, and the client already
    /// validates the chain of every page it applies.
    pub(super) fn take_watched_host_page(
        &self,
        peer: &ProvisionedPeer,
        checkpoint: &CommitCheckpoint,
    ) -> Option<(echo_sync::protocol::CommitPageDto, bool)> {
        let watched = self
            .watched_host_page
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()?;
        if watched.binding != peer.binding || !page_follows(&watched.page, *checkpoint) {
            return None;
        }
        Some((watched.page, watched.more))
    }
}

fn page_follows(page: &CommitPageDto, checkpoint: CommitCheckpoint) -> bool {
    checkpoint
        == (CommitCheckpoint {
            binding: page.binding,
            sequence: page.anchor_sequence,
            digest: page.anchor_digest,
        })
}

/// The only host error that authorizes the peer to replace its snapshot
/// checkpoint. Every other 409 keeps its ordinary conflict handling.
fn snapshot_required_error(error: &ClientError) -> bool {
    matches!(
        error,
        ClientError::HostRejectedCode(reqwest::StatusCode::CONFLICT, code)
            if code == "snapshot_required"
    )
}

fn map_replica_sync_error(error: ReplicaSyncError) -> SyncRuntimeError {
    match error {
        ReplicaSyncError::Client(error) => map_sync_client_error(error),
        ReplicaSyncError::Core(error) => {
            tracing::warn!(
                target: "echo_desktop::sync",
                %error,
                "local sync ledger failed during a peer cycle"
            );
            SyncRuntimeError::SyncLocalStateFailed
        }
        other => {
            tracing::warn!(
                target: "echo_desktop::sync",
                error = %other,
                "peer sync cycle failed"
            );
            SyncRuntimeError::SyncProtocolFailed
        }
    }
}
