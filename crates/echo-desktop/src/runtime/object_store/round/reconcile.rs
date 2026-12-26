//! Inbound range reconciliation: download missing original audio and assets
//! through the receiver, then commit each verified range to the directory.

use super::error::FlowError;
use super::{collect_evidence, load_replay, Env, Ports};
use echo_core::application::object_store::identity::{Choice, Evidence};
use echo_core::application::object_store::incremental::{
    Error as IncrementalError, Incoming, Incremental,
};
use echo_core::application::object_store::join::{
    free_local_id, media_path_for_remote, path_identity, safe_local_path, LocalManifest,
};
use echo_core::application::object_store::receive::{self, Receiver};
use echo_core::application::object_store::recovery::Journal;
use echo_core::application::object_store::{Catalog, ObjectKey};
use echo_core::application::ports::object_store::StoreError;
use echo_core::domain::library::durability::{
    ChangeOrigin, DurableResource, ExpectedRecord, LibraryBatch,
};
use echo_core::domain::library::{
    HybridLogicalClock, LibraryRelativePath, PortableRecord, PortableRecordEnvelope,
    PortableSerialize, RecordKind, SongRecord,
};
use echo_core::domain::object_store::{Digest, Record, Resource, ResourceKind};
use echo_core::{RelativeMediaPath, Revision};
use std::collections::BTreeSet;
use uuid::Uuid;

const MAX_RECONCILE_STEPS: usize = 256;

/// Result of one reconciliation attempt.
pub(super) enum Reconcile {
    /// No inbound range remains.
    Idle,
    /// At least one range or original was applied; reopen and re-run import.
    Applied,
    /// Work remains but a peer, transfer or precondition blocks progress.
    Pending,
}

enum Step {
    Done,
    Pending,
}

/// Apply every inbound range whose originals are locally available, fetching
/// missing originals first. Returns [`Reconcile::Applied`] whenever local
/// state changed so the caller reopens the pass before continuing.
pub(super) fn run(env: &Env<'_>, ports: &Ports<'_>) -> Result<Reconcile, FlowError> {
    let mut applied = false;
    for _ in 0..MAX_RECONCILE_STEPS {
        if !env.fence.is_current() {
            return Ok(settle(applied, false));
        }
        let journal = env.journal();
        let mut pass = match Incremental::open(&journal, ports.version) {
            Ok(pass) => pass,
            Err(IncrementalError::Pending) => return Ok(settle(applied, true)),
            Err(error) => return Err(error.into()),
        };
        if pass.state().writer.frozen().is_some() {
            return Ok(settle(applied, true));
        }
        let incoming = match pass.incoming() {
            Ok(Some(incoming)) => incoming,
            Ok(None) => {
                return Ok(if applied {
                    Reconcile::Applied
                } else {
                    Reconcile::Idle
                })
            }
            Err(IncrementalError::Pending) => return Ok(settle(applied, true)),
            Err(error) => return Err(error.into()),
        };
        let evidence = collect_evidence(env)?;
        let replay = load_replay(env)?;
        let manifest = LocalManifest::read(&replay, &evidence)?;
        let mut fetched = false;
        for digest in &incoming.originals {
            let Some(Record::Resource { resource }) =
                pass.catalog().get(ObjectKey::resource(*digest))
            else {
                return Ok(settle(applied, true));
            };
            let step = match resource.kind {
                ResourceKind::Audio => {
                    if audio_ready(&evidence, resource) {
                        continue;
                    }
                    download_audio(
                        env, ports, &journal, &pass, &evidence, &manifest, &incoming, resource,
                    )?
                }
                ResourceKind::Image | ResourceKind::Lyrics => {
                    if asset_ready(env, resource) {
                        continue;
                    }
                    download_asset(env, ports, &journal, resource)?
                }
            };
            match step {
                Step::Done => {
                    fetched = true;
                    break;
                }
                Step::Pending => return Ok(settle(applied, true)),
            }
        }
        if fetched {
            applied = true;
            continue;
        }
        let batch = match Incremental::restore_batch_with(
            &journal,
            &incoming,
            env.device,
            pass.identities(),
            pass.state(),
            pass.catalog(),
        ) {
            Ok(Some(batch)) => batch,
            Ok(None) | Err(IncrementalError::Pending) => return Ok(settle(applied, true)),
            Err(error) => return Err(error.into()),
        };
        match pass.apply_next(&journal, |_, _| Ok(Some(batch.clone()))) {
            Ok(true) => applied = true,
            Ok(false) | Err(IncrementalError::Pending) => return Ok(settle(applied, true)),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(settle(applied, true))
}

const fn settle(applied: bool, pending: bool) -> Reconcile {
    if applied {
        Reconcile::Applied
    } else if pending {
        Reconcile::Pending
    } else {
        Reconcile::Idle
    }
}

/// Whether every published original referenced by the catalog is locally
/// verifiable. `Incremental::finish` must not advance the complete frontier
/// while any original is still missing or corrupt.
pub(super) fn originals_ready(env: &Env<'_>, catalog: &Catalog, evidence: &Evidence) -> bool {
    catalog.records().all(|record| match record {
        Record::Resource { resource } => match resource.kind {
            ResourceKind::Audio => audio_ready(evidence, resource),
            ResourceKind::Image | ResourceKind::Lyrics => asset_ready(env, resource),
        },
        _ => true,
    })
}

fn audio_ready(evidence: &Evidence, resource: &Resource) -> bool {
    evidence
        .verified
        .values()
        .any(|audio| audio.digest == resource.digest && audio.byte_len == resource.byte_len)
}

fn asset_ready(env: &Env<'_>, resource: &Resource) -> bool {
    let Some(durability) = env.inner.control.durability() else {
        return false;
    };
    match durability.read_asset(env.root, &resource.digest.to_string()) {
        Ok(Some(bytes)) => bytes.len() as u64 == resource.byte_len,
        _ => false,
    }
}

struct RemoteSong {
    shared: Uuid,
    path: RelativeMediaPath,
    added_at: u64,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
}

fn remote_song(record: &Record, digest: Digest) -> Option<RemoteSong> {
    match record {
        Record::Song {
            song_id,
            audio,
            path,
            added_at,
            title,
            artist,
            album,
            ..
        } if *audio == digest => Some(RemoteSong {
            shared: *song_id,
            path: path.clone(),
            added_at: *added_at,
            title: title.clone(),
            artist: artist.clone(),
            album: album.clone(),
        }),
        _ => None,
    }
}

fn find_song(incoming: &Incoming, catalog: &Catalog, digest: Digest) -> Option<RemoteSong> {
    incoming
        .records
        .iter()
        .find_map(|record| remote_song(record, digest))
        .or_else(|| {
            catalog
                .records()
                .find_map(|record| remote_song(record, digest))
        })
}

#[allow(clippy::too_many_arguments)] // One receiver path with all fenced ports.
fn download_audio(
    env: &Env<'_>,
    ports: &Ports<'_>,
    journal: &Journal<'_>,
    pass: &Incremental,
    evidence: &Evidence,
    manifest: &LocalManifest,
    incoming: &Incoming,
    resource: &Resource,
) -> Result<Step, FlowError> {
    let digest = resource.digest;
    let Some(remote) = find_song(incoming, pass.catalog(), digest) else {
        return Ok(Step::Pending);
    };
    let (envelope, local_path, local) = match pass.identities().by_shared(remote.shared) {
        Some(mapping) => {
            let Some(song) = manifest.songs.get(&mapping.local) else {
                return Ok(Step::Pending);
            };
            let envelope =
                PortableRecordEnvelope::new(PortableRecord::Song(song.record.clone()), None)?;
            (envelope, song.record.media_path.clone(), mapping.local)
        }
        None => restore_song(
            env, ports, journal, pass, evidence, manifest, &remote, resource,
        )?,
    };
    let content_hash = envelope.content_hash()?;
    let mut batch = LibraryBatch::new(
        Uuid::new_v5(
            &env.scope.local.as_uuid(),
            format!("echo.round.audio.{}.{}.{}", remote.shared, local, digest).as_bytes(),
        ),
        env.scope.local,
        ChangeOrigin::Remote,
        vec![envelope],
    );
    batch.expected.push(ExpectedRecord {
        kind: RecordKind::Song,
        object_uuid: local,
        content_hash: Some(content_hash),
    });
    batch.resources.push(DurableResource {
        relative_path: local_path.as_str().to_owned(),
        content_hash: digest.to_string(),
        byte_length: resource.byte_len,
    });
    batch.validate()?;
    receive(env, ports, journal, resource, &batch)
}

#[allow(clippy::too_many_arguments)] // One restore plan: environment, ports, journal, pass, evidence, manifest, remote song and resource.
fn restore_song(
    env: &Env<'_>,
    ports: &Ports<'_>,
    journal: &Journal<'_>,
    pass: &Incremental,
    evidence: &Evidence,
    manifest: &LocalManifest,
    remote: &RemoteSong,
    resource: &Resource,
) -> Result<(PortableRecordEnvelope, LibraryRelativePath, Uuid), FlowError> {
    let mut occupied_ids: BTreeSet<Uuid> = manifest.songs.keys().copied().collect();
    occupied_ids.extend(manifest.deleted_songs.iter().copied());
    let local = free_local_id(remote.shared, &occupied_ids);
    let desired = media_path_for_remote(&remote.path)?;
    let mut occupied_paths = BTreeSet::new();
    for song in manifest.songs.values() {
        occupied_paths.insert(path_identity(song.record.media_path.as_str())?);
    }
    let (local_path, _) = safe_local_path(&desired, &mut occupied_paths)?;
    let record = SongRecord {
        song_uuid: local,
        revision: Revision::INITIAL,
        updated_by_device_id: env.device,
        hlc: HybridLogicalClock::new(1, 0),
        media_path: local_path.clone(),
        content_hash: resource.digest.to_string(),
        added_at: remote.added_at,
        title: remote.title.clone(),
        artist: remote.artist.clone(),
        album: remote.album.clone(),
    };
    let envelope = PortableRecordEnvelope::new(PortableRecord::Song(record), None)?;
    let preview = journal.preview_identities(pass.catalog(), evidence)?;
    let batch = LibraryBatch::new(
        Uuid::new_v4(),
        env.scope.local,
        ChangeOrigin::Remote,
        vec![envelope.clone()],
    );
    journal.confirm_identities(
        ports.version,
        &preview,
        evidence,
        &[Choice::Restore {
            local,
            shared: remote.shared,
        }],
        batch,
    )?;
    Ok((envelope, local_path, local))
}

fn download_asset(
    env: &Env<'_>,
    ports: &Ports<'_>,
    journal: &Journal<'_>,
    resource: &Resource,
) -> Result<Step, FlowError> {
    let hash = resource.digest.to_string();
    let mut batch = LibraryBatch::new(
        Uuid::new_v5(
            &env.scope.local.as_uuid(),
            format!("echo.round.asset.{hash}").as_bytes(),
        ),
        env.scope.local,
        ChangeOrigin::Remote,
        Vec::new(),
    );
    batch.resources.push(DurableResource {
        relative_path: format!("echo/assets/{hash}"),
        content_hash: hash,
        byte_length: resource.byte_len,
    });
    batch.validate()?;
    receive(env, ports, journal, resource, &batch)
}

fn receive(
    env: &Env<'_>,
    ports: &Ports<'_>,
    journal: &Journal<'_>,
    resource: &Resource,
    batch: &LibraryBatch,
) -> Result<Step, FlowError> {
    let receiver = Receiver {
        journal,
        libraries: env.inner.libraries.as_ref(),
        files: ports.download,
        store: ports.content,
    };
    match receiver.receive(resource, batch) {
        Ok(_) => Ok(Step::Done),
        Err(
            receive::Error::Store(StoreError::Missing | StoreError::Invalid) | receive::Error::Full,
        ) => Ok(Step::Pending),
        Err(error) => Err(error.into()),
    }
}
