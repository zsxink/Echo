//! Peer-side resource publication methods split from the former
//! monolithic `sync_provisioner.rs`: cached publication, fresh uploads,
//! staging, snapshot enrollment and legacy-replica cleanup.

#[allow(clippy::wildcard_imports)] // 拆分自单文件：继承父模块导入域
use super::*;
use echo_sync::resource_transfer::TransferError;

use super::publication_maintenance::declaration;

fn report_cache_cleanup_failure(error: &TransferError, message: &'static str) {
    // The next cycle rediscovers the same files when live transfers defer cleanup.
    if !matches!(error, TransferError::Storage(io) if io.kind() == std::io::ErrorKind::WouldBlock) {
        tracing::warn!(target: "echo_desktop::sync", %error, "{message}");
    }
}

impl NativeSyncProvisioner {
    pub(super) fn publish_cached_peer_resources(
        &self,
        root: LibraryRootId,
        binding: SyncBinding,
        resources: &Arc<FileResourceStore>,
    ) -> Result<(), SyncRuntimeError> {
        let sets = self
            .database
            .pending_peer_resource_sets(root)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        self.retain_publication_retries(root, binding, &sets);
        self.cleanup_staging(root);
        let clean_cache = resources
            .has_cached_transfers(binding)
            .unwrap_or_else(|error| {
                tracing::warn!(
                    target: "echo_desktop::sync",
                    %error,
                    "could not inspect transfer cache"
                );
                false
            });
        // Recover cache cleanup left behind by an earlier partial failure.
        // Keep hashes still awaiting publication; every other resource already
        // declared in the library has an authoritative local copy.
        let mut pending_hashes = HashMap::<String, usize>::new();
        for target in sets.iter().flat_map(|(_, targets)| targets.iter()) {
            *pending_hashes
                .entry(target.manifest.digest.to_hex())
                .or_default() += 1;
        }
        if clean_cache {
            let published_hashes: Vec<String> = self
                .database
                .local_library_resource_manifests(root)
                .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
                .into_iter()
                .map(|manifest| manifest.digest.to_hex())
                .filter(|hash| !pending_hashes.contains_key(hash))
                .collect();
            if let Err(error) = resources.cleanup_resources(binding, &published_hashes) {
                report_cache_cleanup_failure(
                    &error,
                    "previously published transfer resource cleanup failed",
                );
            }
        }
        for chunk in sets.chunks(RESOURCE_PUBLICATION_BATCH_OBJECTS) {
            let mut published_in_chunk = false;
            let mut cleanup_hashes = Vec::new();
            for (object, targets) in chunk {
                let result = self.publish_cached_object(root, binding, resources, *object, targets);
                if matches!(&result, Ok(false)) {
                    continue;
                }
                if let Err(error) = result {
                    // Each object has its own durable publication journal. An old
                    // missing upload or a conflicting local path must not block
                    // every later accepted song, nor prevent their metadata/UI
                    // refresh. Keep this declaration pending for the next pass.
                    tracing::warn!(
                        target: "echo_desktop::sync",
                        ?object,
                        ?error,
                        "peer resource publication deferred; continuing other objects"
                    );
                    continue;
                }
                published_in_chunk = true;
                for target in targets {
                    let hash = target.manifest.digest.to_hex();
                    if let Some(remaining) = pending_hashes.get_mut(&hash) {
                        *remaining -= 1;
                        if *remaining == 0 {
                            pending_hashes.remove(&hash);
                            cleanup_hashes.push(hash);
                        }
                    }
                }
                self.pending_catalog_changed.store(true, Ordering::Release);
            }
            // One directory scan per published chunk instead of one per object.
            if !cleanup_hashes.is_empty() {
                if let Err(error) = resources.cleanup_resources(binding, &cleanup_hashes) {
                    report_cache_cleanup_failure(
                        &error,
                        "published transfer resource cleanup failed",
                    );
                }
            }
            if published_in_chunk {
                // Notify committed work before attempting the next chunk; later
                // failures cannot revoke this batch's library invalidation.
                self.notify_publication_batch(root);
            }
        }
        if !clean_cache {
            return Ok(());
        }
        self.clean_host_transfer_cache(resources, binding, root)
    }

    fn clean_host_transfer_cache(
        &self,
        resources: &FileResourceStore,
        binding: SyncBinding,
        root: LibraryRootId,
    ) -> Result<(), SyncRuntimeError> {
        let local_owner = DeviceId::from_uuid(self.database.current_device_id().as_uuid());
        if let Err(error) = resources.cleanup_owner(binding, local_owner) {
            report_cache_cleanup_failure(&error, "host-local transfer cache cleanup failed");
        }
        let referenced_hashes: Vec<String> = self
            .database
            .local_library_resource_manifests(root)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
            .into_iter()
            .map(|manifest| manifest.digest.to_hex())
            .collect();
        if let Err(error) = resources.cleanup_stale(
            binding,
            &referenced_hashes,
            Duration::from_secs(24 * 60 * 60),
        ) {
            report_cache_cleanup_failure(
                &error,
                "stale unreferenced transfer cache cleanup failed",
            );
        }
        Ok(())
    }

    pub(super) async fn publish_remote_resources(
        &self,
        client: &LanClient,
        peer: &ProvisionedPeer,
        endpoint: &Url,
        root: LibraryRootId,
        resources: &Arc<FileResourceStore>,
    ) -> Result<(), SyncRuntimeError> {
        let sets = self
            .database
            .pending_remote_resource_sets(root)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        self.retain_publication_retries(root, peer.binding, &sets);
        let library = self
            .database
            .by_id(root)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
            .ok_or(SyncRuntimeError::LibraryUnavailable)?;
        let source = PeerResourceSource {
            provisioner: self,
            client,
            peer,
            endpoint,
            library: &library,
            resources,
        };
        let mut media_pending = false;
        for batch in sets.chunks(RESOURCE_PUBLICATION_BATCH_OBJECTS) {
            let (ready, deferred) = source.stage_batch(batch).await?;
            media_pending |= deferred;
            if !ready.is_empty() {
                media_pending |= self
                    .publish_device_batch(Arc::clone(resources), peer.binding, root, ready)
                    .await?;
            }
        }
        if media_pending {
            return Err(SyncRuntimeError::SyncResourceUnavailable);
        }
        Ok(())
    }

    fn retain_publication_retries(
        &self,
        root: LibraryRootId,
        binding: SyncBinding,
        sets: &[(ObjectKey, Vec<RemoteResourceTarget>)],
    ) {
        self.publication_maintenance
            .lock()
            .expect("publication maintenance lock poisoned")
            .retain_pending(
                root,
                binding,
                &sets.iter().map(|(object, _)| *object).collect(),
            );
    }

    /// The blocking publication owns notification delivery: cancellation can
    /// drop the awaiting transport future, but cannot revoke a committed batch.
    async fn publish_device_batch(
        &self,
        store: Arc<FileResourceStore>,
        binding: SyncBinding,
        root: LibraryRootId,
        objects: Vec<(ObjectKey, Vec<RemoteResourceTarget>)>,
    ) -> Result<bool, SyncRuntimeError> {
        let catalog_changed = Arc::clone(&self.pending_catalog_changed);
        let notifier = self.publication_notifier.clone();
        let database = Arc::clone(&self.database);
        let deps = self.publication.clone();
        let maintenance = Arc::clone(&self.publication_maintenance);
        #[cfg(test)]
        let notifications = Arc::clone(&self.publication_notifications.batches);
        echo_sync::client::spawn_cycle_io(move || {
            let report = publish_remote_resource_batch(
                deps,
                database.as_ref(),
                &store,
                binding,
                root,
                &objects,
            )?;
            {
                let mut state = maintenance
                    .lock()
                    .expect("publication maintenance lock poisoned");
                if state.matches(root, binding) {
                    for (object, targets) in &objects {
                        if report.pending.contains(object) {
                            let fingerprint = declaration(binding, targets, None)?;
                            state.failed(*object, fingerprint, Instant::now());
                        } else {
                            state.clear_retry(*object);
                        }
                    }
                }
                if report.completed > 0 {
                    state.dirty(root);
                }
            }
            // The blocked filesystem job can finish after the caller cancels.
            // Notify committed objects even when another object failed.
            if report.completed > 0 {
                catalog_changed.store(true, Ordering::Release);
                let batch_id = uuid::Uuid::new_v4().to_string();
                #[cfg(test)]
                {
                    notifications.lock().unwrap().push((root, batch_id.clone()));
                }
                if let Some(notifier) = notifier {
                    notifier(root, batch_id);
                }
            }
            report.failure.map_or(Ok(!report.pending.is_empty()), Err)
        })
        .await
        .map_err(|_| SyncRuntimeError::WorkerFailed)?
    }

    pub(super) async fn enroll_peer_snapshot(
        &self,
        client: &LanClient,
        peer: &ProvisionedPeer,
        endpoint: &Url,
    ) -> Result<(), SyncRuntimeError> {
        let rebootstrap = self
            .database
            .replica_rebootstrap_pending(peer.host_device_id, peer.binding)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        self.enroll_peer_snapshot_inner(client, peer, endpoint, rebootstrap)
            .await
    }

    /// Re-establish the replica checkpoint from a fresh host snapshot after
    /// the host proved the old pull anchor belongs to a reclaimed prefix.
    /// This deliberately leaves the old cursor, local catalog and pending
    /// queue in place; only a successfully completed snapshot advances it.
    pub(super) async fn rebootstrap_peer_snapshot(
        &self,
        client: &LanClient,
        peer: &ProvisionedPeer,
        endpoint: &Url,
        root: LibraryRootId,
    ) -> Result<(), SyncRuntimeError> {
        self.database
            .prepare_replica_rebootstrap(peer.host_device_id, root, peer.binding)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        self.enroll_peer_snapshot_inner(client, peer, endpoint, true)
            .await
    }

    async fn enroll_peer_snapshot_inner(
        &self,
        client: &LanClient,
        peer: &ProvisionedPeer,
        endpoint: &Url,
        force: bool,
    ) -> Result<(), SyncRuntimeError> {
        let force = force
            || self
                .database
                .replica_rebootstrap_pending(peer.host_device_id, peer.binding)
                .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        let progress = self
            .database
            .replica_snapshot_progress(peer.host_device_id)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        if progress.is_none()
            && !force
            && self
                .database
                .replica_enrollment_complete(peer.host_device_id)
                .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
        {
            return Ok(());
        }
        let mut page = if let Some((token, index)) = progress {
            match client.pull_snapshot_page(endpoint, &token, index).await {
                Err(error) if expired_snapshot(&error) => {
                    // The host no longer retains this frozen session. Drop
                    // only its incomplete local staging; confirmed state and
                    // durable local edits are never reset by enrollment retry.
                    self.database
                        .discard_snapshot(peer.host_device_id, &token)
                        .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
                    client.begin_snapshot(endpoint, 128).await
                }
                result => result,
            }
        } else {
            client.begin_snapshot(endpoint, 128).await
        }
        .map_err(map_sync_client_error)?;
        loop {
            if page.checkpoint.binding != peer.binding {
                return Err(SyncRuntimeError::LibraryUnavailable);
            }
            // Stage catalog pages before downloading audio: the frozen host
            // snapshot expires after 15 minutes, while media transfer can take
            // longer. Publication downloads from the durable merged manifests.
            let host = peer.host_device_id;
            let database = Arc::clone(&self.database);
            let token = page.snapshot_token.clone();
            let page_index = page.page_index;
            let catalog = Arc::clone(&self.pending_catalog_changed);
            let applied = echo_sync::client::spawn_cycle_io(move || {
                let result = LanClient::apply_snapshot_page(&page, host, database.as_ref());
                if result
                    .as_ref()
                    .is_ok_and(|applied| applied.next_page_index.is_none())
                {
                    catalog.store(true, Ordering::Release);
                }
                result
            })
            .await
            .map_err(|_| SyncRuntimeError::WorkerFailed)?
            .map_err(|error| match error {
                ClientError::RemoteApply(echo_core::error::Error::Conflict { what, .. })
                    if what == "snapshot object identity belongs to another local root" =>
                {
                    SyncRuntimeError::LibraryConflict
                }
                error => {
                    tracing::error!(
                        target: "echo_desktop::sync",
                        page_index,
                        error = %error,
                        "failed to apply remote library snapshot page"
                    );
                    SyncRuntimeError::LibraryUnavailable
                }
            })?;
            let Some(index) = applied.next_page_index else {
                break;
            };
            page = client
                .pull_snapshot_page(endpoint, &token, index)
                .await
                .map_err(map_sync_client_error)?;
        }
        // Private cache is not library publication. Catalog media remains
        // unavailable until the safe file publication journal completes.
        Ok(())
    }

    #[cfg(test)]
    pub(super) async fn upload_pending_resources(
        &self,
        client: &LanClient,
        peer: &ProvisionedPeer,
        endpoint: &Url,
        root: LibraryRootId,
    ) -> Result<(), SyncRuntimeError> {
        let queue = ScopedLocalQueue {
            database: self.database.as_ref(),
            root,
        };
        let mutations = queue
            .pending_local_mutations_with_change_time(512)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        self.upload_resources_for(client, peer, endpoint, root, &mutations)
            .await
    }

    pub(super) async fn upload_resources_for(
        &self,
        client: &LanClient,
        peer: &ProvisionedPeer,
        endpoint: &Url,
        root: LibraryRootId,
        mutations: &[echo_core::application::ports::QueuedMutation],
    ) -> Result<(), SyncRuntimeError> {
        // Two upload streams per session, mirroring the download side. Each
        // declaration keeps its own ordered chunk sequence. The host may need
        // a separate completion for the same bytes declared at another path.
        let pending: Vec<&SharedResourceManifest> = {
            let guard = self
                .uploaded_resources
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let uploaded = guard.get(&peer.binding);
            let mut seen = HashSet::new();
            let pending = mutations
                .iter()
                .flat_map(|queued| &queued.candidate.resource_refs)
                .filter(|resource| {
                    uploaded.is_none_or(|uploaded| !uploaded.contains(*resource))
                        && seen.insert(*resource)
                })
                .collect();
            drop(guard);
            pending
        };
        if pending.is_empty() {
            return Ok(());
        }
        let library = self
            .database
            .by_id(root)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
            .ok_or(SyncRuntimeError::LibraryUnavailable)?;
        observe_transfer(&self.telemetry(), |telemetry| {
            for resource in &pending {
                telemetry.declare_upload(&ResourceRefDto::from(*resource));
            }
        });
        let mut window = pending.into_iter();
        while let Some(first) = window.next() {
            if let Some(second) = window.next() {
                let (first, second) = tokio::join!(
                    self.upload_one_resource(client, peer, endpoint, &library, first),
                    self.upload_one_resource(client, peer, endpoint, &library, second),
                );
                first?;
                second?;
            } else {
                self.upload_one_resource(client, peer, endpoint, &library, first)
                    .await?;
            }
        }
        Ok(())
    }

    pub(super) async fn upload_one_resource(
        &self,
        client: &LanClient,
        peer: &ProvisionedPeer,
        endpoint: &Url,
        library: &LibraryRoot,
        resource: &SharedResourceManifest,
    ) -> Result<(), SyncRuntimeError> {
        let content_hash = resource.digest.to_hex();
        let request = PrepareResource {
            binding: peer.binding,
            resource: ResourceRefDto::from(resource),
        };
        let expected_hash = content_hash.clone();
        let database = Arc::clone(&self.database);
        let library = library.clone();
        let manifest = resource.clone();
        let source = echo_sync::client::spawn_cycle_io(move || {
            let sources = local_resource_candidates(database.as_ref(), &library, &manifest)?;
            verified_local_resource(sources, &expected_hash, manifest.length)
        })
        .await
        .map_err(|_| SyncRuntimeError::WorkerFailed)??;
        let progress = client
            .prepare_resource(endpoint, &request)
            .await
            .map_err(map_sync_client_error)?;
        observe_transfer(&self.telemetry(), |telemetry| telemetry.upload(&progress));
        if progress.complete {
            self.remember_uploaded(peer.binding, resource);
            return Ok(());
        }
        let Some(source) = source else {
            tracing::warn!(
                target: "echo_desktop::sync",
                content_hash = %content_hash,
                "local resource is missing or changed since indexing; upload deferred"
            );
            return Err(SyncRuntimeError::SyncResourceUnavailable);
        };
        let telemetry = self.telemetry();
        client
            .upload_prepared_resource(endpoint, peer.binding, progress, source, |progress| {
                observe_transfer(&telemetry, |telemetry| telemetry.upload(progress));
            })
            .await
            .map_err(map_sync_client_error)?;
        self.remember_uploaded(peer.binding, resource);
        Ok(())
    }
}

type PublicationSet = (ObjectKey, Vec<RemoteResourceTarget>);

struct PeerResourceSource<'a> {
    provisioner: &'a NativeSyncProvisioner,
    client: &'a LanClient,
    peer: &'a ProvisionedPeer,
    endpoint: &'a Url,
    library: &'a LibraryRoot,
    resources: &'a Arc<FileResourceStore>,
}

#[derive(Clone, Copy)]
enum FetchResource {
    AllowNetwork,
    LocalOnly,
}

#[derive(Clone, Copy)]
enum StageResource {
    Ready,
    Backoff,
    Missing,
}

impl PeerResourceSource<'_> {
    async fn stage_batch(
        &self,
        batch: &[PublicationSet],
    ) -> Result<(Vec<PublicationSet>, bool), SyncRuntimeError> {
        let maintenance = &self.provisioner.publication_maintenance;
        let now = Instant::now();
        let attempts = {
            let mut state = maintenance
                .lock()
                .expect("publication maintenance lock poisoned");
            batch
                .iter()
                .map(|(object, targets)| {
                    // Deferred objects still check for matching durable local
                    // bytes. Downloads for other objects cannot reset the delay.
                    let fingerprint = declaration(self.peer.binding, targets, None)?;
                    let fetch = if state.ready(*object, fingerprint, now) {
                        FetchResource::AllowNetwork
                    } else {
                        FetchResource::LocalOnly
                    };
                    Ok((fingerprint, fetch))
                })
                .collect::<Result<Vec<_>, SyncRuntimeError>>()?
        };
        // Resource pairs straddle object boundaries so small songs retain
        // two concurrent downloads. Results are still tracked per object.
        let mut window = batch
            .iter()
            .enumerate()
            .flat_map(|(index, (_, targets))| targets.iter().map(move |target| (index, target)));
        let mut missing = HashSet::new();
        let mut attempted = HashSet::new();
        while let Some(first) = window.by_ref().find(|(index, _)| !missing.contains(index)) {
            let second = window.by_ref().find(|(index, _)| !missing.contains(index));
            let first_attempt = self.stage_resource(first.1, attempts[first.0].1);
            if let Some(second) = second {
                let (a, b) = tokio::join!(
                    first_attempt,
                    self.stage_resource(second.1, attempts[second.0].1)
                );
                record_stage(first.0, a?, &mut missing, &mut attempted);
                record_stage(second.0, b?, &mut missing, &mut attempted);
            } else {
                record_stage(first.0, first_attempt.await?, &mut missing, &mut attempted);
            }
        }
        let mut state = maintenance
            .lock()
            .expect("publication maintenance lock poisoned");
        if state.matches(self.library.id(), self.peer.binding) {
            for index in attempted {
                let object = batch[index].0;
                state.failed(object, attempts[index].0, Instant::now());
                tracing::warn!(target: "echo_desktop::sync", ?object,
                    error_code = "sync_resource_unavailable", "remote resource unavailable; retry deferred");
            }
        }
        drop(state);
        let ready = batch
            .iter()
            .enumerate()
            .filter(|(index, _)| !missing.contains(index))
            .map(|(_, set)| set.clone())
            .collect();
        Ok((ready, !missing.is_empty()))
    }

    /// A current declaration can come from a local tag edit whose bytes have
    /// not reached the host yet. Reuse only full length/hash verified local
    /// content; caching it never acknowledges its pending mutation or upload.
    async fn stage_resource(
        &self,
        target: &RemoteResourceTarget,
        fetch: FetchResource,
    ) -> Result<StageResource, SyncRuntimeError> {
        let owner = DeviceId::from_uuid(self.provisioner.database.current_device_id().as_uuid());
        let binding = self.peer.binding;
        let database = Arc::clone(&self.provisioner.database);
        let library = self.library.clone();
        let manifest = target.manifest.clone();
        let store = Arc::clone(self.resources);
        let reused = echo_sync::client::spawn_cycle_io(move || {
            let request = PrepareResource {
                binding,
                resource: ResourceRefDto::from(&manifest),
            };
            match store.verify_complete(binding, &request.resource) {
                Ok(()) => return Ok(true),
                Err(TransferError::Unknown) => (),
                Err(_) => return Err(SyncRuntimeError::LibraryUnavailable),
            }
            let sources = local_resource_candidates(database.as_ref(), &library, &manifest)?;
            let Some(mut source) =
                verified_local_resource(sources, &manifest.digest.to_hex(), manifest.length)?
            else {
                return Ok(false);
            };
            // Snapshot mutable library bytes before publishing a completion;
            // source changes must not poison resumable network checkpoints.
            store
                .import_local_reader(owner, &request, &mut source)
                .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
            Ok::<bool, SyncRuntimeError>(true)
        })
        .await
        .map_err(|_| SyncRuntimeError::WorkerFailed)??;
        if reused {
            return Ok(StageResource::Ready);
        }
        if matches!(fetch, FetchResource::LocalOnly) {
            return Ok(StageResource::Backoff);
        }
        observe_transfer(&self.provisioner.telemetry(), |telemetry| {
            telemetry.declare_download(&ResourceRefDto::from(&target.manifest));
        });
        let tracked: Arc<dyn ResourceTransferPort> = Arc::new(TrackedDownloadStore {
            store: Arc::clone(self.resources),
            telemetry: self.provisioner.telemetry(),
        });
        match self
            .client
            .download_resource(
                self.endpoint,
                owner,
                &PrepareResource {
                    binding,
                    resource: ResourceRefDto::from(&target.manifest),
                },
                tracked,
            )
            .await
            .map_err(map_sync_client_error)
        {
            Ok(_) => Ok(StageResource::Ready),
            Err(SyncRuntimeError::SyncResourceUnavailable) => Ok(StageResource::Missing),
            Err(error) => Err(error),
        }
    }
}

fn record_stage(
    index: usize,
    outcome: StageResource,
    missing: &mut HashSet<usize>,
    attempted: &mut HashSet<usize>,
) {
    match outcome {
        StageResource::Ready => (),
        StageResource::Backoff => {
            missing.insert(index);
        }
        StageResource::Missing => {
            missing.insert(index);
            attempted.insert(index);
        }
    }
}

fn expired_snapshot(error: &ClientError) -> bool {
    use reqwest::StatusCode;
    match error {
        ClientError::HostRejected(StatusCode::GONE | StatusCode::CONFLICT) => true,
        ClientError::HostRejectedCode(StatusCode::GONE, code) => {
            code == "snapshot_expired_or_unknown"
        }
        ClientError::HostRejectedCode(StatusCode::CONFLICT, code) => code == "snapshot_unavailable",
        _ => false,
    }
}

#[cfg(test)]
mod snapshot_errors {
    use super::*;
    #[test]
    fn only_expired_or_missing_snapshots_restart_enrollment() {
        use reqwest::StatusCode;
        assert!(expired_snapshot(&ClientError::HostRejectedCode(
            StatusCode::GONE,
            "snapshot_expired_or_unknown".into()
        )));
        assert!(expired_snapshot(&ClientError::HostRejected(
            StatusCode::CONFLICT
        )));
        assert!(!expired_snapshot(&ClientError::HostRejectedCode(
            StatusCode::CONFLICT,
            "library_binding_mismatch".into()
        )));
    }
}
