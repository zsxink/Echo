//! Peer-side resource publication methods split from the former
//! monolithic `sync_provisioner.rs`: cached publication, fresh uploads,
//! staging, snapshot enrollment and legacy-replica cleanup.

#[allow(clippy::wildcard_imports)] // 拆分自单文件：继承父模块导入域
use super::*;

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
                tracing::warn!(
                    target: "echo_desktop::sync",
                    %error,
                    "previously published transfer resource cleanup failed"
                );
            }
        }
        for chunk in sets.chunks(RESOURCE_PUBLICATION_BATCH_OBJECTS) {
            let mut published_in_chunk = false;
            let mut cleanup_hashes = Vec::new();
            for (object, targets) in chunk {
                let database = Arc::clone(&self.database);
                if let Err(error) = publish_remote_resource_set(
                    self.publication.clone(),
                    database.as_ref(),
                    resources,
                    binding,
                    root,
                    *object,
                    targets,
                ) {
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
                    tracing::warn!(
                        target: "echo_desktop::sync",
                        %error,
                        "published transfer resource cleanup failed"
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
            tracing::warn!(
                target: "echo_desktop::sync",
                %error,
                "host-local transfer cache cleanup failed"
            );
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
            tracing::warn!(
                target: "echo_desktop::sync",
                %error,
                "stale unreferenced transfer cache cleanup failed"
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
        let library = self
            .database
            .by_id(root)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
            .ok_or(SyncRuntimeError::LibraryUnavailable)?;
        let database = Arc::clone(&self.database);
        // Publish in bounded object batches. Within a batch every resource is
        // staged before any object is published, two resources at a time: the
        // design's "two resource streams per session". Downloading one resource
        // per object and publishing between them made a page of small songs
        // cost one round trip plus one journal append each, which is what
        // pushed media-bearing changes well past the one-second discovery
        // promise. Publication stays in page order because the journal appends
        // one operation per object. A staging failure leaves only the current
        // batch unpublished for the next cycle, which is idempotent: the blobs
        // that did arrive come back as `prepare`-complete, and every earlier
        // batch stays published.
        for batch in sets.chunks(RESOURCE_PUBLICATION_BATCH_OBJECTS) {
            let mut window = batch.iter().flat_map(|(_object, targets)| targets.iter());
            while let Some(first) = window.next() {
                if let Some(second) = window.next() {
                    let (first, second) = tokio::join!(
                        self.stage_remote_resource(
                            client, peer, endpoint, &library, first, resources
                        ),
                        self.stage_remote_resource(
                            client, peer, endpoint, &library, second, resources
                        ),
                    );
                    first?;
                    second?;
                } else {
                    self.stage_remote_resource(client, peer, endpoint, &library, first, resources)
                        .await?;
                }
            }
            let store = Arc::clone(resources);
            let binding = peer.binding;
            self.publish_device_batch(
                self.publication.clone(),
                Arc::clone(&database),
                store,
                binding,
                root,
                batch,
            )
            .await?;
        }
        Ok(())
    }

    /// The blocking publication owns notification delivery: cancellation can
    /// drop the awaiting transport future, but cannot revoke a committed batch.
    async fn publish_device_batch(
        &self,
        deps: RemoteResourcePublishDeps,
        database: Arc<SqliteDatabase>,
        store: Arc<FileResourceStore>,
        binding: SyncBinding,
        root: LibraryRootId,
        batch: &[(ObjectKey, Vec<RemoteResourceTarget>)],
    ) -> Result<(), SyncRuntimeError> {
        let catalog_changed = Arc::clone(&self.pending_catalog_changed);
        let notifier = self.publication_notifier.clone();
        #[cfg(test)]
        let notifications = std::sync::Arc::clone(&self.publication_notifications.batches);
        let objects: Vec<(ObjectKey, Vec<RemoteResourceTarget>)> = batch
            .iter()
            .map(|(object, targets)| (*object, targets.clone()))
            .collect();
        tokio::task::spawn_blocking(move || {
            publish_remote_resource_batch(
                deps,
                database.as_ref(),
                &store,
                binding,
                root,
                &objects,
            )?;
            // Blocking publication may complete after the cancellable
            // transport future has been dropped. Retain that work too.
            catalog_changed.store(true, Ordering::Release);
            let batch_id = uuid::Uuid::new_v4().to_string();
            #[cfg(test)]
            {
                notifications.lock().unwrap().push((root, batch_id.clone()));
            }
            if let Some(notifier) = notifier {
                notifier(root, batch_id);
            }
            Ok::<(), SyncRuntimeError>(())
        })
        .await
        .map_err(|_| SyncRuntimeError::WorkerFailed)??;
        Ok(())
    }

    /// A current declaration can come from a local tag edit whose bytes have
    /// not reached the host yet. Reuse only full length/hash verified local
    /// content; caching it never acknowledges its pending mutation or upload.
    pub(super) async fn stage_remote_resource(
        &self,
        client: &LanClient,
        peer: &ProvisionedPeer,
        endpoint: &Url,
        library: &LibraryRoot,
        target: &RemoteResourceTarget,
        resources: &Arc<FileResourceStore>,
    ) -> Result<(), SyncRuntimeError> {
        let owner = DeviceId::from_uuid(self.database.current_device_id().as_uuid());
        let binding = peer.binding;
        let database = Arc::clone(&self.database);
        let library = library.clone();
        let manifest = target.manifest.clone();
        let store = Arc::clone(resources);
        let reused = tokio::task::spawn_blocking(move || {
            let request = PrepareResource {
                binding,
                resource: ResourceRefDto::from(&manifest),
            };
            if store.verify_complete(binding, &request.resource).is_ok() {
                return Ok(true);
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
            return Ok(());
        }
        observe_transfer(&self.telemetry(), |telemetry| {
            telemetry.declare_download(&ResourceRefDto::from(&target.manifest));
        });
        let tracked: Arc<dyn ResourceTransferPort> = Arc::new(TrackedDownloadStore {
            store: Arc::clone(resources),
            telemetry: self.telemetry(),
        });
        client
            .download_resource(
                endpoint,
                owner,
                &PrepareResource {
                    binding,
                    resource: ResourceRefDto::from(&target.manifest),
                },
                tracked,
            )
            .await
            .map_err(map_sync_client_error)?;
        Ok(())
    }

    pub(super) async fn enroll_peer_snapshot(
        &self,
        client: &LanClient,
        peer: &ProvisionedPeer,
        endpoint: &Url,
    ) -> Result<(), SyncRuntimeError> {
        if self
            .database
            .replica_enrollment_complete(peer.host_device_id)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
        {
            return Ok(());
        }
        let progress = self
            .database
            .replica_snapshot_progress(peer.host_device_id)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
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
            let applied = tokio::task::spawn_blocking(move || {
                LanClient::apply_snapshot_page(&page, host, database.as_ref())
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
                self.pending_catalog_changed.store(true, Ordering::Release);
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
        let source = tokio::task::spawn_blocking(move || {
            let sources = local_resource_candidates(database.as_ref(), &library, &manifest)?;
            verified_local_resource(sources, &expected_hash, manifest.length)
        })
        .await
        .map_err(|_| SyncRuntimeError::WorkerFailed)??;
        let Some(mut source) = source else {
            tracing::warn!(
                target: "echo_desktop::sync",
                content_hash = %content_hash,
                "local resource is missing or changed since indexing; upload deferred"
            );
            return Ok(());
        };
        let mut progress = client
            .prepare_resource(endpoint, &request)
            .await
            .map_err(map_sync_client_error)?;
        observe_transfer(&self.telemetry(), |telemetry| telemetry.upload(&progress));
        if progress.complete {
            self.remember_uploaded(peer.binding, resource);
            return Ok(());
        }
        let chunks = resource.length.div_ceil(MAX_RESOURCE_CHUNK_BYTES as u64);
        for index in 0..chunks {
            let index = u32::try_from(index).map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
            if progress.confirmed_chunks.contains(&index) {
                continue;
            }
            let offset = u64::from(index) * MAX_RESOURCE_CHUNK_BYTES as u64;
            let length =
                usize::try_from((resource.length - offset).min(MAX_RESOURCE_CHUNK_BYTES as u64))
                    .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
            let (file, bytes) = tokio::task::spawn_blocking(move || {
                source.seek(SeekFrom::Start(offset))?;
                let mut bytes = vec![0; length];
                source.read_exact(&mut bytes)?;
                Ok::<_, std::io::Error>((source, bytes))
            })
            .await
            .map_err(|_| SyncRuntimeError::WorkerFailed)?
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
            source = file;
            progress = client
                .upload_resource_chunk(endpoint, peer.binding, &progress, index, bytes)
                .await
                .map_err(map_sync_client_error)?;
            observe_transfer(&self.telemetry(), |telemetry| telemetry.upload(&progress));
        }
        let progress = client
            .complete_resource(endpoint, peer.binding, &progress)
            .await
            .map_err(map_sync_client_error)?;
        observe_transfer(&self.telemetry(), |telemetry| telemetry.upload(&progress));
        self.remember_uploaded(peer.binding, resource);
        Ok(())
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
