//! Maintenance, inventory and setup wire operations for the loopback counting
//! stand-in. Kept separate from the core request handlers.

use super::server::{read_object, write_object, Data, ObjectKind, StoredClaim};
use super::wire::*;
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::domain::object_store::maintenance::{parse_key, ProtocolKey};
use echo_core::domain::object_store::{claim_key, Claim, Digest, Document};
use uuid::Uuid;

fn decode_req<T: serde::de::DeserializeOwned>(meta: &[u8]) -> StoreResult<T> {
    decode(meta).map_err(|_| StoreError::Invalid)
}

fn head_entry(data: &Data) -> StoreResult<Option<(Vec<u8>, String)>> {
    let Some(snapshot) = &data.head else {
        return Ok(None);
    };
    let bytes = snapshot.head.encode().map_err(StoreError::Protocol)?;
    Ok(Some((bytes, snapshot.token.clone())))
}

type ClaimEntry = (Vec<u8>, String, Option<u64>);

fn claim_entry(data: &Data, space: Uuid, digest: Digest) -> StoreResult<Option<ClaimEntry>> {
    let Some(stored) = data.claims.get(&(space, digest)) else {
        return Ok(None);
    };
    let bytes = stored.claim.encode().map_err(StoreError::Protocol)?;
    Ok(Some((
        bytes,
        stored.token.clone(),
        stored.modified_epoch_secs,
    )))
}

const fn remote(key: String, bytes: u64, token: String, modified: Option<u64>) -> WireRemoteObject {
    WireRemoteObject {
        key,
        byte_len: bytes,
        token,
        modified_epoch_secs: modified,
    }
}

fn list_objects(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: PrefixReq = decode_req(meta)?;
    data.stats.object_lists = data.stats.object_lists.saturating_add(1);
    let mut objects = Vec::new();
    if "head.json".starts_with(&request.prefix) {
        if let Some((bytes, token)) = head_entry(data)? {
            objects.push(remote(
                "head.json".into(),
                u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                token,
                None,
            ));
        }
    }
    for (key, object) in &data.objects {
        if key.starts_with(&request.prefix) {
            objects.push(remote(
                key.clone(),
                object.byte_len,
                object.etag.clone(),
                object.modified_epoch_secs,
            ));
        }
    }
    for ((space, digest), stored) in &data.claims {
        let key = claim_key(*space, *digest);
        if !key.starts_with(&request.prefix) {
            continue;
        }
        let bytes = stored.claim.encode().map_err(StoreError::Protocol)?;
        objects.push(remote(
            key,
            u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            stored.token.clone(),
            stored.modified_epoch_secs,
        ));
    }
    objects.sort_by(|left, right| left.key.cmp(&right.key));
    Ok((encode(&objects), Vec::new()))
}

fn head_object(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: KeyReq = decode_req(meta)?;
    data.stats.object_heads = data.stats.object_heads.saturating_add(1);
    if request.key == "head.json" {
        let Some((bytes, token)) = head_entry(data)? else {
            return Err(StoreError::Missing);
        };
        return Ok((
            encode(&remote(
                request.key,
                u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                token,
                None,
            )),
            Vec::new(),
        ));
    }
    if let ProtocolKey::Claim { space, digest } = parse_key(&request.key) {
        let Some((bytes, token, modified)) = claim_entry(data, space, digest)? else {
            return Err(StoreError::Missing);
        };
        return Ok((
            encode(&remote(
                request.key,
                u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                token,
                modified,
            )),
            Vec::new(),
        ));
    }
    let Some(object) = data.objects.get(&request.key) else {
        return Err(StoreError::Missing);
    };
    Ok((
        encode(&remote(
            request.key,
            object.byte_len,
            object.etag.clone(),
            object.modified_epoch_secs,
        )),
        Vec::new(),
    ))
}

fn read_object_wire(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: ReadObjectReq = decode_req(meta)?;
    data.stats.object_reads = data.stats.object_reads.saturating_add(1);
    let bytes = if request.key == "head.json" {
        let Some((bytes, _)) = head_entry(data)? else {
            return Err(StoreError::Missing);
        };
        data.stats.server_disk_read_bytes = data
            .stats
            .server_disk_read_bytes
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        bytes
    } else if let ProtocolKey::Claim { space, digest } = parse_key(&request.key) {
        let Some((bytes, _, _)) = claim_entry(data, space, digest)? else {
            return Err(StoreError::Missing);
        };
        data.stats.server_disk_read_bytes = data
            .stats
            .server_disk_read_bytes
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        bytes
    } else {
        read_object(data, &request.key)?.0
    };
    if bytes.len() > request.limit {
        return Err(StoreError::Invalid);
    }
    Ok((Vec::new(), bytes))
}

fn delete_object(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: DeleteObjectReq = decode_req(meta)?;
    data.stats.object_deletes = data.stats.object_deletes.saturating_add(1);
    if request.key == "head.json" {
        return Err(StoreError::Denied);
    }
    if let ProtocolKey::Claim { space, digest } = parse_key(&request.key) {
        if data.deny_claim_delete {
            return Err(StoreError::Denied);
        }
        let Some(stored) = data.claims.get(&(space, digest)) else {
            return Err(StoreError::Missing);
        };
        if stored.token != request.token {
            return Err(StoreError::Changed);
        }
        let bytes = stored.claim.encode().map_err(StoreError::Protocol)?;
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        data.claims.remove(&(space, digest));
        data.stats.object_delete_bytes = data.stats.object_delete_bytes.saturating_add(len);
        return Ok((encode(&len), Vec::new()));
    }
    let Some(object) = data.objects.get(&request.key) else {
        return Err(StoreError::Missing);
    };
    if object.etag != request.token {
        return Err(StoreError::Changed);
    }
    let len = object.byte_len;
    data.objects.remove(&request.key);
    data.stats.object_delete_bytes = data.stats.object_delete_bytes.saturating_add(len);
    Ok((encode(&len), Vec::new()))
}

fn list_multipart(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: PrefixReq = decode_req(meta)?;
    data.stats.multipart_lists = data.stats.multipart_lists.saturating_add(1);
    let uploads: Vec<WireMultipartUpload> = data
        .uploads
        .iter()
        .filter(|upload| upload.key.starts_with(&request.prefix))
        .cloned()
        .collect();
    Ok((encode(&uploads), Vec::new()))
}

fn list_versions(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: PrefixReq = decode_req(meta)?;
    data.stats.version_lists = data.stats.version_lists.saturating_add(1);
    if data.versioning != Some(true) {
        return Ok((
            encode(&WireVersionListing {
                state: WireVersioningState::Disabled,
                versions: Vec::new(),
            }),
            Vec::new(),
        ));
    }
    let mut versions = Vec::new();
    if "head.json".starts_with(&request.prefix) {
        if let Some((bytes, _)) = head_entry(data)? {
            versions.push(WireObjectVersion {
                key: "head.json".into(),
                version_id: "head-current".into(),
                is_latest: true,
                delete_marker: false,
                byte_len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                modified_epoch_secs: None,
            });
        }
    }
    for (key, object) in &data.objects {
        if key.starts_with(&request.prefix) {
            versions.push(WireObjectVersion {
                key: key.clone(),
                version_id: "current".into(),
                is_latest: true,
                delete_marker: false,
                byte_len: object.byte_len,
                modified_epoch_secs: object.modified_epoch_secs,
            });
        }
    }
    for ((space, digest), stored) in &data.claims {
        let key = claim_key(*space, *digest);
        if !key.starts_with(&request.prefix) {
            continue;
        }
        let bytes = stored.claim.encode().map_err(StoreError::Protocol)?;
        versions.push(WireObjectVersion {
            key,
            version_id: "current".into(),
            is_latest: true,
            delete_marker: false,
            byte_len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            modified_epoch_secs: stored.modified_epoch_secs,
        });
    }
    for version in &data.history_versions {
        if version.key.starts_with(&request.prefix) {
            versions.push(version.clone());
        }
    }
    Ok((
        encode(&WireVersionListing {
            state: WireVersioningState::Enabled,
            versions,
        }),
        Vec::new(),
    ))
}

fn configure(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: WireConfig = decode_req(meta)?;
    if let Some(versioning) = request.versioning {
        data.versioning = Some(versioning);
    }
    if let Some(deny) = request.deny_claim_delete {
        data.deny_claim_delete = deny;
    }
    if let Some(drop) = request.drop_publish_responses {
        data.drop_publish_responses = drop;
    }
    if let Some(barrier) = request.publish_barrier {
        data.publish_barrier = (barrier > 1).then_some(barrier);
    }
    if let Some(epoch) = request.object_epoch_secs {
        data.object_epoch_secs = Some(epoch);
    }
    Ok((Vec::new(), Vec::new()))
}

fn seed_object(data: &mut Data, meta: &[u8], body: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: WireSeedObject = decode_req(meta)?;
    if let ProtocolKey::Claim { space, digest } = parse_key(&request.key) {
        let claim = Claim::decode(body).map_err(StoreError::Protocol)?;
        if claim.resource_space_id != space || claim.digest != digest {
            return Err(StoreError::Invalid);
        }
        let token = Digest::of(body).to_string();
        data.claims.insert(
            (space, digest),
            StoredClaim {
                claim,
                token,
                modified_epoch_secs: request.modified_epoch_secs,
            },
        );
        return Ok((Vec::new(), Vec::new()));
    }
    write_object(
        data,
        &request.key,
        body,
        ObjectKind::Other,
        Digest::of(body).to_string(),
        request.modified_epoch_secs,
    )?;
    Ok((Vec::new(), Vec::new()))
}

fn seed_upload(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: WireSeedUpload = decode_req(meta)?;
    data.uploads.push(WireMultipartUpload {
        key: request.key,
        upload_id: request.upload_id,
        initiated_epoch_secs: request.initiated_epoch_secs,
    });
    Ok((Vec::new(), Vec::new()))
}

fn seed_version(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: WireSeedVersion = decode_req(meta)?;
    data.history_versions.push(WireObjectVersion {
        key: request.key,
        version_id: request.version_id,
        is_latest: request.is_latest,
        delete_marker: request.delete_marker,
        byte_len: request.byte_len,
        modified_epoch_secs: request.modified_epoch_secs,
    });
    Ok((Vec::new(), Vec::new()))
}

fn arm_drop(data: &mut Data, meta: &[u8]) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    let request: WireArmDrop = decode_req(meta)?;
    data.drop_publish_responses = request.count;
    Ok((Vec::new(), Vec::new()))
}

pub fn dispatch(
    data: &mut Data,
    op: u8,
    meta: &[u8],
    body: &[u8],
) -> StoreResult<(Vec<u8>, Vec<u8>)> {
    match op {
        OP_LIST_OBJECTS => list_objects(data, meta),
        OP_HEAD_OBJECT => head_object(data, meta),
        OP_READ_OBJECT => read_object_wire(data, meta),
        OP_DELETE_OBJECT => delete_object(data, meta),
        OP_LIST_MULTIPART => list_multipart(data, meta),
        OP_LIST_VERSIONS => list_versions(data, meta),
        OP_CONFIG => configure(data, meta),
        OP_SEED_OBJECT => seed_object(data, meta, body),
        OP_SEED_UPLOAD => seed_upload(data, meta),
        OP_SEED_VERSION => seed_version(data, meta),
        OP_ARM_DROP_PUBLISH => arm_drop(data, meta),
        _ => Err(StoreError::Invalid),
    }
}

pub fn clear(data: &mut Data) {
    data.head = None;
    data.objects.clear();
    data.claims.clear();
    data.uploads.clear();
    data.history_versions.clear();
    data.versioning = None;
    data.deny_claim_delete = false;
    data.drop_publish_responses = 0;
    data.publish_barrier = None;
    data.object_epoch_secs = None;
    data.staging_active = 0;
}
