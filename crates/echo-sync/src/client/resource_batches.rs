//! Upload and local download groups share the configured recovery granularity.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;

use echo_core::domain::sync::{DeviceId, SyncBinding};
use reqwest::{StatusCode, Url};

use super::{
    binding_header, read_host_rejection, resource_progress, send_sync_request, sync_url,
    validate_transfer_progress, ClientError, LanClient, REQUEST_TIMEOUT,
};
use crate::protocol::MAX_RESOURCE_CHUNK_BYTES;
use crate::resource_transfer::chunk_batch_wire::{self, CONTENT_TYPE};
use crate::resource_transfer::{
    PrepareResource, ResourceBatchSize, ResourceChunk, ResourceTransferPort, TransferError,
    TransferProgress,
};

struct OwnedChunk {
    index: u32,
    bytes: Vec<u8>,
}

impl OwnedChunk {
    fn verified_slice(&self) -> ResourceChunk<'_> {
        ResourceChunk {
            index: self.index,
            digest: *blake3::hash(&self.bytes).as_bytes(),
            bytes: &self.bytes,
        }
    }
}

fn missing_indices(
    progress: &TransferProgress,
    from: u32,
) -> Result<impl Iterator<Item = u32> + '_, ClientError> {
    let total = progress
        .resource
        .length
        .div_ceil(MAX_RESOURCE_CHUNK_BYTES as u64);
    let total = u32::try_from(total).map_err(|_| ClientError::InvalidResponseBody)?;
    Ok((from..total).filter(|index| progress.confirmed_chunks.binary_search(index).is_err()))
}

struct UploadGroup {
    chunks: Vec<OwnedChunk>,
    encoded: Option<Vec<u8>>,
}

fn read_group(
    mut file: File,
    indices: Vec<u32>,
    total_length: u64,
) -> Result<(File, UploadGroup), ClientError> {
    if file
        .metadata()
        .map_err(|_| ClientError::InvalidResponseBody)?
        .len()
        != total_length
    {
        return Err(ClientError::InvalidResponseBody);
    }
    let mut chunks = Vec::with_capacity(indices.len());
    for index in indices {
        let offset = u64::from(index) * MAX_RESOURCE_CHUNK_BYTES as u64;
        let length = (total_length - offset).min(MAX_RESOURCE_CHUNK_BYTES as u64);
        let mut bytes =
            vec![0; usize::try_from(length).map_err(|_| ClientError::InvalidResponseBody)?];
        file.seek(SeekFrom::Start(offset))
            .map_err(|_| ClientError::InvalidResponseBody)?;
        file.read_exact(&mut bytes)
            .map_err(|_| ClientError::InvalidResponseBody)?;
        chunks.push(OwnedChunk { index, bytes });
    }
    let encoded = if chunks.len() > 1 {
        let slices: Vec<_> = chunks.iter().map(OwnedChunk::verified_slice).collect();
        Some(chunk_batch_wire::encode(&slices).map_err(|_| ClientError::InvalidResponseBody)?)
    } else {
        None
    };
    Ok((file, UploadGroup { chunks, encoded }))
}

impl LanClient {
    /// Configure the number of chunks accumulated before one resource checkpoint.
    #[must_use]
    pub const fn with_resource_batch_size(mut self, size: ResourceBatchSize) -> Self {
        self.resource_batch_size = size;
        self
    }

    /// Transfer an authorized file through a resumable upload with bounded groups.
    ///
    /// # Errors
    /// Reports a changed source file, transport failure or rejected upload.
    pub async fn upload_resource_file(
        &self,
        endpoint: &Url,
        request: &PrepareResource,
        path: PathBuf,
    ) -> Result<TransferProgress, ClientError> {
        let progress = self.prepare_resource(endpoint, request).await?;
        if progress.complete {
            return Ok(progress);
        }
        let file = tokio::task::spawn_blocking(move || File::open(path))
            .await
            .map_err(|_| ClientError::InvalidResponseBody)?
            .map_err(|_| ClientError::InvalidResponseBody)?;
        self.upload_prepared_resource(endpoint, request.binding, progress, file, |_| {})
            .await
    }

    /// Resume a prepared upload using the caller's verified local file handle.
    /// The observer receives durable acknowledgements, including on fallback.
    ///
    /// # Errors
    /// Reports a changed source file, transport failure or rejected upload.
    pub async fn upload_prepared_resource(
        &self,
        endpoint: &Url,
        binding: SyncBinding,
        mut progress: TransferProgress,
        mut source: File,
        mut observe: impl FnMut(&TransferProgress),
    ) -> Result<TransferProgress, ClientError> {
        validate_transfer_progress(&progress, &progress.resource)?;
        let mut group_size = self.resource_batch_size.chunks();
        let mut from = 0;
        while !progress.complete {
            let indices: Vec<_> = missing_indices(&progress, from)?.take(group_size).collect();
            let Some(last) = indices.last() else {
                let completed = self.complete_resource(endpoint, binding, &progress).await?;
                observe(&completed);
                return Ok(completed);
            };
            from = last + 1;
            let total_length = progress.resource.length;
            let (next_file, UploadGroup { chunks, encoded }) =
                tokio::task::spawn_blocking(move || read_group(source, indices, total_length))
                    .await
                    .map_err(|_| ClientError::InvalidResponseBody)??;
            source = next_file;
            if let Some(body) = encoded {
                if let Some(next) = self
                    .try_upload_group(endpoint, binding, &progress, &chunks, body)
                    .await?
                {
                    observe(&next);
                    progress = next;
                    continue;
                }
                // Keep the initial declaration and existing acknowledged set.
                group_size = 1;
            }
            for chunk in chunks {
                if progress.complete
                    || progress
                        .confirmed_chunks
                        .binary_search(&chunk.index)
                        .is_ok()
                {
                    continue;
                }
                let next = self
                    .upload_resource_chunk(endpoint, binding, &progress, chunk.index, chunk.bytes)
                    .await?;
                validate_advanced(&progress, &next)?;
                observe(&next);
                progress = next;
            }
        }
        Ok(progress)
    }

    async fn try_upload_group(
        &self,
        endpoint: &Url,
        binding: SyncBinding,
        progress: &TransferProgress,
        chunks: &[OwnedChunk],
        body: Vec<u8>,
    ) -> Result<Option<TransferProgress>, ClientError> {
        let url = sync_url(
            endpoint,
            &format!("/v1/resources/{}/chunk-batches", progress.upload_id),
        )?;
        let count = u32::try_from(chunks.len()).map_err(|_| ClientError::InvalidResponseBody)?;
        let response = send_sync_request(
            self.http
                .put(url)
                .bearer_auth(&self.bearer_token)
                .header("x-echo-binding", binding_header(binding)?)
                .header(reqwest::header::CONTENT_TYPE, CONTENT_TYPE)
                .timeout(REQUEST_TIMEOUT * count)
                .body(body),
        )
        .await?;
        if !response.status().is_success() {
            let (error, empty) = read_host_rejection(response).await;
            return if batch_unsupported(&error, empty) {
                Ok(None)
            } else {
                Err(error)
            };
        }
        let updated = resource_progress(response).await?;
        validate_transfer_progress(&updated, &progress.resource)?;
        validate_advanced(progress, &updated)?;
        if !updated.complete
            && chunks.iter().any(|chunk| {
                updated
                    .confirmed_chunks
                    .binary_search(&chunk.index)
                    .is_err()
            })
        {
            return Err(ClientError::InvalidResponseBody);
        }
        Ok(Some(updated))
    }

    /// Resume and verify a resource using bounded writes to the local store.
    ///
    /// # Errors
    /// Reports invalid or incomplete content, transport or local storage failure.
    pub async fn download_resource(
        &self,
        endpoint: &Url,
        owner: DeviceId,
        request: &PrepareResource,
        store: Arc<dyn ResourceTransferPort>,
    ) -> Result<TransferProgress, ClientError> {
        let local_request = request.clone();
        let local_store = Arc::clone(&store);
        let progress = local_io(tokio::task::spawn_blocking(move || {
            local_store.prepare(owner, &local_request)
        }))
        .await?;
        if progress.complete {
            return Ok(progress);
        }
        let mut group = Vec::with_capacity(self.resource_batch_size.chunks());
        for index in missing_indices(&progress, 0)? {
            let bytes = self
                .download_resource_chunk(endpoint, request.binding, &request.resource, index)
                .await?;
            group.push(OwnedChunk { index, bytes });
            if group.len() == self.resource_batch_size.chunks() {
                group = persist_group(&store, request.binding, owner, &progress.upload_id, group)
                    .await?;
            }
        }
        if !group.is_empty() {
            persist_group(&store, request.binding, owner, &progress.upload_id, group).await?;
        }
        let binding = request.binding;
        local_io(tokio::task::spawn_blocking(move || {
            store.complete(binding, owner, &progress.upload_id)
        }))
        .await
    }
}

fn batch_unsupported(error: &ClientError, empty: bool) -> bool {
    matches!(error, ClientError::HostRejected(StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED) if empty)
        || matches!(error, ClientError::HostRejectedCode(StatusCode::NOT_IMPLEMENTED, code) if code == "resource_chunk_batches_unsupported")
}

fn validate_advanced(
    previous: &TransferProgress,
    next: &TransferProgress,
) -> Result<(), ClientError> {
    if next.upload_id != previous.upload_id
        || (!next.complete
            && previous
                .confirmed_chunks
                .iter()
                .any(|index| next.confirmed_chunks.binary_search(index).is_err()))
    {
        return Err(ClientError::InvalidResponseBody);
    }
    Ok(())
}

async fn local_io<T>(
    task: tokio::task::JoinHandle<Result<T, TransferError>>,
) -> Result<T, ClientError> {
    task.await
        .map_err(|_| ClientError::InvalidResponseBody)?
        .map_err(|_| ClientError::InvalidResponseBody)
}

async fn persist_group(
    store: &Arc<dyn ResourceTransferPort>,
    binding: SyncBinding,
    owner: DeviceId,
    upload: &str,
    mut group: Vec<OwnedChunk>,
) -> Result<Vec<OwnedChunk>, ClientError> {
    let store = Arc::clone(store);
    let upload = upload.to_owned();
    local_io(tokio::task::spawn_blocking(move || {
        let slices: Vec<_> = group.iter().map(OwnedChunk::verified_slice).collect();
        if slices.len() > 1 {
            match store.write_chunks(binding, owner, &upload, &slices) {
                Ok(_) => {
                    group.clear();
                    return Ok(group);
                }
                Err(TransferError::BatchUnsupported) => (),
                Err(error) => return Err(error),
            }
        }
        for chunk in slices {
            let hash = blake3::Hash::from_bytes(chunk.digest).to_hex();
            store.write_chunk(
                binding,
                owner,
                &upload,
                chunk.index,
                hash.as_str(),
                chunk.bytes,
            )?;
        }
        group.clear();
        Ok(group)
    }))
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resource_error_is_not_a_missing_batch_capability() {
        for (status, code) in [
            (StatusCode::NOT_FOUND, "resource_not_found"),
            (StatusCode::UNAUTHORIZED, "unauthorized"),
            (StatusCode::CONFLICT, "library_binding_mismatch"),
            (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "resource_storage_unavailable",
            ),
            (StatusCode::NOT_IMPLEMENTED, "resources_unavailable"),
        ] {
            assert!(!batch_unsupported(
                &ClientError::HostRejectedCode(status, code.into()),
                false
            ));
        }
    }
}
