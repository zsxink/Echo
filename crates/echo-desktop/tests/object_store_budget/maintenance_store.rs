//! Maintenance/inventory wire adapter for the loopback counting store.

use super::client::TcpStore;
use super::wire::*;
use echo_core::application::ports::object_store::maintenance::{
    MaintenanceStore, MultipartUpload, ObjectVersion, RemoteObject, VersionListing,
};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::domain::object_store::maintenance::VersioningState;

fn decode_result<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> StoreResult<T> {
    decode(bytes).map_err(|_| StoreError::Invalid)
}

const fn versioning_state(state: WireVersioningState) -> VersioningState {
    match state {
        WireVersioningState::Unknown => VersioningState::Unknown,
        WireVersioningState::Disabled => VersioningState::Disabled,
        WireVersioningState::Enabled => VersioningState::Enabled,
        WireVersioningState::Suspended => VersioningState::Suspended,
    }
}

fn remote(object: WireRemoteObject) -> RemoteObject {
    RemoteObject {
        key: object.key,
        byte_len: object.byte_len,
        token: object.token,
        modified_epoch_secs: object.modified_epoch_secs,
    }
}

impl MaintenanceStore for TcpStore {
    fn list_objects(&self, prefix: &str) -> StoreResult<Vec<RemoteObject>> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.object_lists = stats.object_lists.saturating_add(1);
        });
        let request = PrefixReq {
            prefix: prefix.to_owned(),
        };
        let (meta, _) = self.request(OP_LIST_OBJECTS, &encode(&request), &[])?;
        let objects: Vec<WireRemoteObject> = decode_result(&meta)?;
        Ok(objects.into_iter().map(remote).collect())
    }

    fn head_object(&self, key: &str) -> StoreResult<RemoteObject> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.object_heads = stats.object_heads.saturating_add(1);
        });
        let request = KeyReq {
            key: key.to_owned(),
        };
        let (meta, _) = self.request(OP_HEAD_OBJECT, &encode(&request), &[])?;
        decode_result(&meta).map(remote)
    }

    fn read_object(&self, key: &str, limit: usize) -> StoreResult<Vec<u8>> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.object_reads = stats.object_reads.saturating_add(1);
        });
        let request = ReadObjectReq {
            key: key.to_owned(),
            limit,
        };
        let (_, body) = self.request(OP_READ_OBJECT, &encode(&request), &[])?;
        Ok(body)
    }

    fn list_multipart_uploads(&self, prefix: &str) -> StoreResult<Vec<MultipartUpload>> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.multipart_lists = stats.multipart_lists.saturating_add(1);
        });
        let request = PrefixReq {
            prefix: prefix.to_owned(),
        };
        let (meta, _) = self.request(OP_LIST_MULTIPART, &encode(&request), &[])?;
        let uploads: Vec<WireMultipartUpload> = decode_result(&meta)?;
        Ok(uploads
            .into_iter()
            .map(|upload| MultipartUpload {
                key: upload.key,
                upload_id: upload.upload_id,
                initiated_epoch_secs: upload.initiated_epoch_secs,
            })
            .collect())
    }

    fn list_versions(&self, prefix: &str) -> StoreResult<VersionListing> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.version_lists = stats.version_lists.saturating_add(1);
        });
        let request = PrefixReq {
            prefix: prefix.to_owned(),
        };
        let (meta, _) = self.request(OP_LIST_VERSIONS, &encode(&request), &[])?;
        let listing: WireVersionListing = decode_result(&meta)?;
        Ok(VersionListing {
            state: versioning_state(listing.state),
            versions: listing
                .versions
                .into_iter()
                .map(|version| ObjectVersion {
                    key: version.key,
                    version_id: version.version_id,
                    is_latest: version.is_latest,
                    delete_marker: version.delete_marker,
                    byte_len: version.byte_len,
                    modified_epoch_secs: version.modified_epoch_secs,
                })
                .collect(),
        })
    }

    fn delete_object(&self, key: &str, token: &str) -> StoreResult<()> {
        self.bump(|stats| {
            stats.total_requests = stats.total_requests.saturating_add(1);
            stats.object_deletes = stats.object_deletes.saturating_add(1);
        });
        let request = DeleteObjectReq {
            key: key.to_owned(),
            token: token.to_owned(),
        };
        let (meta, _) = self.request(OP_DELETE_OBJECT, &encode(&request), &[])?;
        let deleted: u64 = decode_result(&meta).unwrap_or(0);
        self.bump(|stats| {
            stats.object_delete_bytes = stats.object_delete_bytes.saturating_add(deleted);
        });
        Ok(())
    }
}
