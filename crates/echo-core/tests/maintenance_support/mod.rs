#![allow(dead_code, clippy::missing_const_for_fn, clippy::unused_self)]
//! Shared temporary-library fixtures for maintenance integration tests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use echo_core::application::continuation::{ContinuationReport, ContinueFromRecords};
use echo_core::application::library_commit::commit_then_project;
use echo_core::application::maintenance::MaintenanceService;
use echo_core::application::ports::{
    ControlPlanePort, LibraryDurabilityPort, LibraryProjectionVerifiedPort, LibraryRepository,
    MaintenanceReportSink,
};
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::ids::{LibraryRootId, PlaylistId, PlaylistItemId, Revision, SongId};
use echo_core::domain::library::durability::{
    ChangeOrigin, CommitOutcome, LibraryBatch, LibraryCommit, LibraryReplay, RecordRemoval,
};
use echo_core::domain::library::maintenance_config::MaintenanceConfig;
use echo_core::domain::library::{
    DeviceId, FavoriteRecord, HybridLogicalClock, LibraryId, LibraryManifest, LibraryRelativePath,
    PlayStatsRecord, PlaylistItemRecord, PlaylistRecord, PortableRecord, PortableRecordEnvelope,
    PortableSyncMetadata, RecordKind, SongRecord, TombstoneRecord,
};
use echo_core::domain::object_store::cleanup::SyncStateVerifier;
use echo_core::domain::sync::ObjectVersion;
use echo_core::error::Error;
use echo_core::infrastructure::filesystem::{RootControlPlane, RootRegistry};
use echo_core::infrastructure::sqlite::SqliteDatabase;
use uuid::Uuid;

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub registry: RootRegistry,
    pub root: LibraryRootId,
    pub library: LibraryId,
    pub plane: RootControlPlane,
    pub database: SqliteDatabase,
}

impl Fixture {
    pub fn new() -> Self {
        Self::with_manifest_version(3)
    }

    pub fn with_manifest_version(format_version: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let registry = RootRegistry::new();
        let root = LibraryRootId::new();
        registry.register(root, dir.path());
        let library = LibraryId::from_uuid(Uuid::from_u128(0x7001));
        let plane = RootControlPlane::new(registry.clone());
        let mut manifest = LibraryManifest::new(library, "maintenance-integration");
        manifest.format_version = format_version;
        plane.write_manifest(root, &manifest).unwrap();
        let database = SqliteDatabase::open(dir.path().join("state.sqlite")).unwrap();
        LibraryRepository::upsert(
            &database,
            &LibraryRoot::new(root, dir.path().to_path_buf(), true, true),
        )
        .unwrap();
        Self {
            dir,
            registry,
            root,
            library,
            plane,
            database,
        }
    }

    pub fn fresh_plane(&self) -> RootControlPlane {
        RootControlPlane::new(self.registry.clone())
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    pub fn batch(&self, operation: u128, records: Vec<PortableRecordEnvelope>) -> LibraryBatch {
        LibraryBatch::new(
            Uuid::from_u128(operation),
            self.library,
            ChangeOrigin::LocalEdit,
            records,
        )
    }

    pub fn commit_only(&self, batch: &LibraryBatch) -> CommitOutcome {
        let outcome = LibraryDurabilityPort::commit(&self.plane, self.root, batch).unwrap();
        assert!(!matches!(
            outcome.status,
            echo_core::domain::library::durability::CommitStatus::NotSaved
        ));
        outcome
    }

    pub fn commit_and_project(&self, batch: &LibraryBatch) -> LibraryCommit {
        let mut committed = None;
        commit_then_project(&self.plane, self.root, batch, |commit| {
            let applied = self
                .database
                .project_verified_library_commit(self.root, commit)?;
            assert!(applied, "setup commits are projected sequentially");
            committed = Some(commit.clone());
            Ok(())
        })
        .unwrap();
        committed.unwrap()
    }

    pub fn commit_operation(&self, batch: &LibraryBatch) -> LibraryCommit {
        LibraryDurabilityPort::commit(&self.plane, self.root, batch).unwrap();
        LibraryDurabilityPort::read_operation(&self.plane, self.root, batch.operation_id)
            .unwrap()
            .unwrap()
    }

    pub fn replay(&self) -> LibraryReplay {
        LibraryDurabilityPort::recover(&self.fresh_plane(), self.root).unwrap()
    }

    pub fn run_maintenance(
        &self,
        config: &MaintenanceConfig,
        sync_state: SyncStateVerifier,
        logger: Option<&dyn MaintenanceReportSink>,
    ) -> Result<echo_core::domain::library::MaintenanceReport, Error> {
        MaintenanceService::with_sync_state(
            self.root,
            config,
            &self.plane,
            &self.plane,
            &self.database,
            logger,
            sync_state,
        )
        .run_maintenance()
    }

    pub fn continue_library(&self) -> ContinuationReport {
        ContinueFromRecords::new(&self.plane, &self.database, &self.database, &self.database)
            .with_projection(&self.database)
            .run(self.root)
            .unwrap()
    }

    pub fn favorite_path(&self, id: Uuid) -> String {
        let id = id.to_string();
        format!("echo/records/favorites/{}/{id}.json", &id[..2])
    }

    pub fn item_path(&self, id: Uuid) -> String {
        let id = id.to_string();
        format!("echo/records/playlist-items/{}/{id}.json", &id[..2])
    }

    pub fn tombstone_path(&self, id: Uuid) -> String {
        let id = id.to_string();
        format!("echo/records/tombstones/favorites/{}/{id}.json", &id[..2])
    }

    pub fn legacy_tombstone_path(&self, id: Uuid) -> String {
        let id = id.to_string();
        format!("echo/records/tombstones/{}/{id}.json", &id[..2])
    }
}

pub fn hlc() -> HybridLogicalClock {
    HybridLogicalClock::new(1_700_000_000, 0)
}

pub fn favorite_envelope(id: Uuid, value: bool) -> PortableRecordEnvelope {
    PortableRecordEnvelope::new(
        PortableRecord::Favorite(FavoriteRecord {
            song_uuid: id,
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::new(),
            hlc: hlc(),
            is_favorite: value,
            favorited_at: None,
        }),
        None,
    )
    .unwrap()
}

pub fn favorite_envelope_with_revision(
    id: Uuid,
    value: bool,
    revision: u64,
) -> PortableRecordEnvelope {
    PortableRecordEnvelope::new(
        PortableRecord::Favorite(FavoriteRecord {
            song_uuid: id,
            revision: Revision::from_u64(revision),
            updated_by_device_id: DeviceId::new(),
            hlc: hlc(),
            is_favorite: value,
            favorited_at: None,
        }),
        None,
    )
    .unwrap()
}

pub fn song_envelope(id: Uuid, title: &str, added_at: u64) -> PortableRecordEnvelope {
    let media_path = format!("media/{id}.flac");
    PortableRecordEnvelope::new(
        PortableRecord::Song(SongRecord {
            song_uuid: id,
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::new(),
            hlc: hlc(),
            media_path: LibraryRelativePath::new(&media_path).unwrap(),
            content_hash: "hash".to_owned(),
            added_at,
            title: Some(title.to_owned()),
            artist: Some("artist".to_owned()),
            album: None,
        }),
        None,
    )
    .unwrap()
}

pub fn playlist_envelope(id: Uuid, name: &str) -> PortableRecordEnvelope {
    PortableRecordEnvelope::new(
        PortableRecord::Playlist(PlaylistRecord {
            playlist_uuid: id,
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::new(),
            hlc: hlc(),
            display_name: name.to_owned(),
            created_at: None,
            cover_asset: None,
        }),
        None,
    )
    .unwrap()
}

pub fn playlist_item_envelope(
    id: Uuid,
    playlist: Uuid,
    song: Uuid,
    position: u64,
    added_at: Option<u64>,
    wall_secs: u64,
) -> PortableRecordEnvelope {
    PortableRecordEnvelope::new(
        PortableRecord::PlaylistItem(PlaylistItemRecord {
            item_uuid: id,
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::new(),
            hlc: HybridLogicalClock::new(wall_secs, 0),
            playlist_uuid: playlist,
            song_uuid: song,
            position,
            added_at,
        }),
        None,
    )
    .unwrap()
}

pub fn play_stats_envelope(song: Uuid) -> PortableRecordEnvelope {
    PortableRecordEnvelope::new(
        PortableRecord::PlayStats(PlayStatsRecord {
            song_uuid: song,
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::new(),
            hlc: hlc(),
            by_device: BTreeMap::new(),
        }),
        None,
    )
    .unwrap()
}

pub fn tombstone_envelope(id: Uuid, commit_seq: u64) -> PortableRecordEnvelope {
    let record = TombstoneRecord {
        object_uuid: id,
        deleted_kind: RecordKind::Favorite,
        revision: Revision::from_u64(2),
        updated_by_device_id: DeviceId::new(),
        hlc: hlc(),
    };
    let sync = (commit_seq > 0).then(|| PortableSyncMetadata {
        binding: echo_core::domain::sync::SyncBinding {
            library_id: echo_core::domain::sync::LibraryId::from_uuid(Uuid::from_u128(0x7010)),
            authority_id: echo_core::domain::sync::AuthorityId::from_uuid(Uuid::from_u128(0x7011)),
            epoch: echo_core::domain::sync::Epoch::INITIAL,
        },
        object_version: ObjectVersion::from_commit_seq(
            echo_core::domain::sync::CommitSeq::from_u64(commit_seq),
        ),
        aliases: Vec::new(),
    });
    PortableRecordEnvelope::new(PortableRecord::Tombstone(record), sync).unwrap()
}

pub fn removal_for(
    fixture: &Fixture,
    kind: RecordKind,
    deleted_kind: Option<RecordKind>,
    id: Uuid,
    relative: &str,
) -> RecordRemoval {
    let bytes = std::fs::read(fixture.path(relative)).unwrap();
    RecordRemoval {
        kind,
        object_uuid: id,
        deleted_kind,
        expected_digest: blake3::hash(&bytes).to_hex().to_string(),
    }
}

pub fn set_age_days(path: &Path, days: u64) {
    let timestamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .cast_signed()
        - days.cast_signed() * 86_400;
    filetime::set_file_mtime(path, filetime::FileTime::from_unix_time(timestamp, 0)).unwrap();
}

pub fn snapshot_files(root: &Path, relative: &str) -> BTreeMap<String, Vec<u8>> {
    let mut result = BTreeMap::new();
    let base = root.join(relative);
    collect_files(root, &base, &mut result);
    result
}

fn collect_files(root: &Path, directory: &Path, result: &mut BTreeMap<String, Vec<u8>>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(root, &path, result);
        } else if let Ok(relative) = path.strip_prefix(root) {
            result.insert(
                relative.to_string_lossy().replace('\\', "/"),
                std::fs::read(&path).unwrap(),
            );
        }
    }
}

pub fn checkpoint_index(fixture: &Fixture) -> BTreeMap<String, String> {
    let raw =
        std::fs::read_to_string(fixture.path("echo/state/materialized-checkpoint.json")).unwrap();
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let mut files = BTreeMap::new();
    for digest in value["files_snapshot"]["shards"]
        .as_object()
        .unwrap()
        .values()
    {
        let leaf = std::fs::read(fixture.path(&format!(
            "echo/state/checkpoint-chunks/{}.json",
            digest.as_str().unwrap()
        )))
        .unwrap();
        let map: BTreeMap<String, String> = serde_json::from_slice(&leaf).unwrap();
        files.extend(map);
    }
    files
}

pub fn recording_sync(commit_seq: u64) -> SyncStateVerifier {
    let binding = echo_core::domain::sync::SyncBinding {
        library_id: echo_core::domain::sync::LibraryId::from_uuid(Uuid::from_u128(0x7010)),
        authority_id: echo_core::domain::sync::AuthorityId::from_uuid(Uuid::from_u128(0x7011)),
        epoch: echo_core::domain::sync::Epoch::INITIAL,
    };
    let device = echo_core::domain::sync::DeviceSyncProgress {
        device: echo_core::domain::sync::DeviceId::from_uuid(Uuid::from_u128(0x7020)),
        checkpoint: echo_core::domain::sync::CommitCheckpoint {
            binding,
            sequence: echo_core::domain::sync::CommitSeq::from_u64(commit_seq),
            digest: [0; 32],
        },
    };
    SyncStateVerifier::synchronized(binding, vec![device])
}

pub fn empty_removal_batch(fixture: &Fixture, operation: u128) -> LibraryBatch {
    LibraryBatch::new(
        Uuid::from_u128(operation),
        fixture.library,
        ChangeOrigin::Recovery,
        vec![],
    )
}

pub fn ids() -> (Uuid, Uuid, Uuid, Uuid) {
    (
        Uuid::from_u128(0x7101),
        Uuid::from_u128(0x7102),
        Uuid::from_u128(0x7103),
        Uuid::from_u128(0x7104),
    )
}

pub fn song_id(id: Uuid) -> SongId {
    SongId::from_uuid(id)
}
pub fn playlist_id(id: Uuid) -> PlaylistId {
    PlaylistId::from_uuid(id)
}
pub fn item_id(id: Uuid) -> PlaylistItemId {
    PlaylistItemId::from_uuid(id)
}

// Keep the tail helper referenced without coupling tests to internals.
#[allow(dead_code)]
pub fn age_hours() -> Duration {
    Duration::from_secs(3600)
}

// Unused imports retained by helper signatures only when referenced.
#[allow(dead_code)]
fn _control_plane_trait(_: &dyn ControlPlanePort) {}

pub fn scoped_state(
    namespace: echo_core::domain::library::durability::StateNamespace,
    target: echo_core::domain::library::durability::StateTarget,
    payload: serde_json::Value,
) -> echo_core::domain::library::durability::DurableStateChange {
    echo_core::domain::library::durability::DurableStateChange::scoped(
        echo_core::domain::library::durability::StateKey { namespace, target },
        payload,
    )
    .unwrap()
}

pub fn pending_namespace() -> echo_core::domain::library::durability::StateNamespace {
    echo_core::domain::library::durability::StateNamespace::Bound {
        binding: echo_core::domain::sync::SyncBinding {
            library_id: echo_core::domain::sync::LibraryId::from_uuid(Uuid::from_u128(0x7010)),
            authority_id: echo_core::domain::sync::AuthorityId::from_uuid(Uuid::from_u128(0x7011)),
            epoch: echo_core::domain::sync::Epoch::INITIAL,
        },
    }
}

pub fn mutation_author() -> echo_core::domain::sync::DeviceId {
    echo_core::domain::sync::DeviceId::from_uuid(Uuid::from_u128(0x7020))
}

pub fn pending_states(
    index: u128,
    frozen_at_ms: u64,
    status: echo_core::domain::library::durability::MutationStatus,
) -> Vec<echo_core::domain::library::durability::DurableStateChange> {
    use echo_core::domain::library::durability::{
        FrozenMutation, MutationDisposition, MutationOperation, StateTarget,
    };
    use echo_core::domain::library::PortableSerialize;
    use echo_core::domain::sync::{MutationCandidate, MutationId, ObjectKey};
    let author = mutation_author();
    let mutation_id = MutationId::from_uuid(Uuid::from_u128(0x7200 + index));
    let candidate = MutationCandidate {
        mutation_id,
        origin_device_id: author,
        origin_seq: 1,
        previous_mutation_id: None,
        object: ObjectKey::Song(SongId::from_uuid(Uuid::from_u128(0x7300 + index))),
        base_object_version: None,
        payload: serde_json::json!({"title": format!("pending-{index}")}),
        resource_refs: vec![],
    };
    let original_body = serde_json::to_string(&candidate.payload).unwrap();
    let frozen = FrozenMutation {
        candidate,
        operation: MutationOperation::Upsert,
        local_revision: Revision::from_u64(1),
        frozen_at_ms,
        original_body,
        original_resources_body: "[]".into(),
        payload_digest: "a".repeat(64),
    };
    let body_digest = frozen.content_hash().unwrap();
    let namespace = pending_namespace();
    let pending = scoped_state(
        namespace.clone(),
        StateTarget::Mutation {
            author,
            mutation_id,
            body_digest: body_digest.clone(),
        },
        serde_json::json!({"frozen": frozen}),
    );
    let disposition = scoped_state(
        namespace.clone(),
        StateTarget::MutationDisposition {
            author,
            mutation_id,
            body_digest: body_digest.clone(),
        },
        serde_json::json!({
            "disposition": MutationDisposition {
                author,
                mutation_id,
                frozen_body_digest: body_digest,
                status,
                outcome: None,
            }
        }),
    );
    let proof = scoped_state(
        namespace,
        StateTarget::Receipt {
            author,
            mutation_id,
        },
        serde_json::json!({
            "author": author.as_uuid().to_string(),
            "mutation_id": mutation_id.as_uuid().to_string()
        }),
    );
    vec![pending, disposition, proof]
}

pub fn state_relative(kind: echo_core::domain::library::durability::StateKind, id: Uuid) -> String {
    format!("echo/state/{}/{id}.json", kind.directory())
}

pub fn state_index_map(
    states: &[echo_core::domain::library::durability::DurableStateChange],
) -> BTreeMap<String, String> {
    states
        .iter()
        .map(|state| {
            (
                state_relative(state.kind, state.id),
                blake3::hash(&serde_json::to_vec(state).unwrap())
                    .to_hex()
                    .to_string(),
            )
        })
        .collect()
}

#[allow(dead_code)]
pub fn noop() {}
