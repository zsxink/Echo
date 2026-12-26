//! Shared inventory rendering and post-maintenance verification helpers.

use super::client::TcpStore;
use super::fixture::{catalog_facts, CatalogFacts};
use super::scenarios::Checks;
use super::Measured;
use echo_core::application::object_store::maintenance::{LocalUsage, SpaceAmount, SpacePreview};
use echo_core::application::object_store::Catalog;
use echo_core::application::ports::object_store::{ContentStore, Start};
use echo_core::domain::object_store::{Digest, Record};
use serde_json::json;
use std::io::Read;

pub struct Subcase {
    pub details: serde_json::Value,
    pub measured: Measured,
    pub checks: Vec<super::scenarios::Check>,
}

fn amount(value: SpaceAmount) -> serde_json::Value {
    json!({ "objects": value.objects, "bytes": value.bytes })
}

fn local(value: Option<LocalUsage>) -> serde_json::Value {
    value.map_or(serde_json::Value::Null, |local| {
        json!({
            "effective": amount(local.effective),
            "protected": amount(local.protected),
            "reclaimable": amount(local.reclaimable),
            "unknown": amount(local.unknown),
            "trash": amount(local.trash),
            "pending_conflicts": local.pending_conflicts,
            "complete": local.complete,
        })
    })
}

fn optional_amount(value: Option<SpaceAmount>) -> serde_json::Value {
    value.map_or(serde_json::Value::Null, amount)
}

pub fn inventory(preview: &SpacePreview) -> serde_json::Value {
    let orphans: Vec<serde_json::Value> = preview
        .orphans
        .iter()
        .map(|orphan| {
            json!({
                "key": orphan.key,
                "kind": format!("{:?}", orphan.kind),
                "bytes": orphan.bytes,
                "category": format!("{:?}", orphan.category),
                "protection": orphan.protection.map(|reason| format!("{reason:?}")),
                "modified_epoch_secs": orphan.modified_epoch_secs,
            })
        })
        .collect();
    let unknown_keys: Vec<serde_json::Value> = preview
        .unknown_keys
        .iter()
        .map(|object| json!({ "key": object.key, "bytes": object.bytes }))
        .collect();
    let candidates: Vec<serde_json::Value> = preview
        .candidates
        .iter()
        .map(|candidate| {
            json!({
                "key": candidate.key,
                "kind": format!("{:?}", candidate.kind),
                "bytes": candidate.byte_len,
                "token": candidate.token,
            })
        })
        .collect();
    let versions = &preview.costs.bucket_versions;
    json!({
        "complete": preview.complete,
        "failure": preview.failure.as_ref().map(|failure| format!("{failure:?}")),
        "root": {
            "library_id": preview.root.library_id,
            "generation": preview.root.generation,
            "version": preview.root.version,
            "publish_id": preview.root.publish_id,
            "resource_space_id": preview.root.resource_space_id,
            "mode": format!("{:?}", preview.root.mode),
        },
        "local": local(preview.local),
        "effective": amount(preview.effective),
        "protected": amount(preview.protected),
        "reclaimable": amount(preview.reclaimable),
        "unknown": amount(preview.unknown),
        "orphans": orphans,
        "candidates": candidates,
        "unknown_keys": unknown_keys,
        "claims": {
            "held": preview.costs.claims.held,
            "complete": preview.costs.claims.complete,
            "abandoned": preview.costs.claims.abandoned,
            "bytes": preview.costs.claims.bytes,
        },
        "orphan_costs": {
            "historical_pages": amount(preview.costs.historical_pages),
            "old_originals": amount(preview.costs.old_originals),
            "probes": amount(preview.costs.probes),
        },
        "historical_versions": {
            "state": format!("{:?}", versions.state),
            "entries": optional_amount(versions.entries),
            "history": optional_amount(versions.history),
        },
        "multipart": {
            "uploads": preview.costs.incomplete_multipart.uploads,
            "bytes": preview.costs.incomplete_multipart.bytes,
        },
        "physical": {
            "visible_logical_bytes": preview.physical.visible_logical_bytes,
            "historical_version_bytes": preview.physical.historical_version_bytes,
            "incomplete_multipart_bytes": preview.physical.incomplete_multipart_bytes,
            "total_physical_bytes": preview.physical.total_physical_bytes,
            "versioning": format!("{:?}", preview.physical.versioning),
        },
        "limitations": preview.limitations,
    })
}

pub struct CatalogVerification {
    pub facts: CatalogFacts,
    pub resources: usize,
    pub readable: usize,
    pub all_readable: bool,
    pub total_bytes: u64,
}

pub fn verify_catalog_content(
    admin: &TcpStore,
    expected_songs: usize,
    expected_resources: usize,
) -> Result<CatalogVerification, String> {
    let facts = catalog_facts(admin)?;
    let catalog = Catalog::load(admin).map_err(|error| format!("catalog reload: {error}"))?;
    let mut resources = 0usize;
    let mut readable = 0usize;
    let mut total_bytes = 0u64;
    for record in catalog.records() {
        let Record::Resource { resource } = record else {
            continue;
        };
        resources = resources.saturating_add(1);
        let mut stream = admin
            .open(resource, Start::Beginning)
            .map_err(|error| format!("open valid resource {}: {error:?}", resource.digest))?;
        let mut bytes = Vec::new();
        stream
            .reader
            .read_to_end(&mut bytes)
            .map_err(|error| format!("read valid resource {}: {error}", resource.digest))?;
        if u64::try_from(bytes.len()).ok() == Some(resource.byte_len)
            && Digest::of(&bytes) == resource.digest
        {
            readable = readable.saturating_add(1);
            total_bytes = total_bytes.saturating_add(resource.byte_len);
        }
    }
    let all_readable = facts.summary.songs == expected_songs
        && facts.summary.audio_resources == expected_resources
        && resources == expected_resources
        && readable == expected_resources
        && facts.summary.unique_audio_digests == expected_resources;
    Ok(CatalogVerification {
        facts,
        resources,
        readable,
        all_readable,
        total_bytes,
    })
}

pub fn check_catalog(
    checks: &mut Checks,
    prefix: &str,
    verification: &CatalogVerification,
    expected_songs: usize,
) {
    checks.eq_usize(
        &format!("{prefix}.resources_loaded"),
        expected_songs,
        verification.resources,
    );
    checks.eq_usize(
        &format!("{prefix}.catalog_songs"),
        expected_songs,
        verification.facts.summary.songs,
    );
    checks.eq_usize(
        &format!("{prefix}.catalog_resources"),
        expected_songs,
        verification.facts.summary.audio_resources,
    );
    checks.eq_usize(
        &format!("{prefix}.resources_readable"),
        expected_songs,
        verification.readable,
    );
    checks.eq_bool(
        &format!("{prefix}.all_readable"),
        true,
        verification.all_readable,
    );
}
