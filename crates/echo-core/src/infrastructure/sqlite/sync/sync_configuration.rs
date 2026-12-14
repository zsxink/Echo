//! Read-only sync provisioning facts for native host composition.

#![allow(clippy::missing_errors_doc)]

use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::domain::ids::LibraryRootId;
use crate::domain::sync::{
    AuthorityId, CommitCheckpoint, CommitSeq, DeviceId, Epoch, LibraryId, SyncBinding,
    SyncSessionIntent,
};
use crate::error::Error;

use super::super::support::storage;
use super::super::SqliteDatabase;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SyncConfiguration {
    pub binding: SyncBinding,
    pub host: bool,
    pub local_root: LibraryRootId,
    pub local_device: DeviceId,
    pub session_intent: SyncSessionIntent,
    /// Independent host switch; only controls online log deletion.
    pub host_log_truncation: bool,
}

/// Current host authorization and its opaque secure-store reference.
pub struct AuthorizedPeerCredential {
    pub device: DeviceId,
    pub handle: String,
    pub generation: [u8; 16],
}

impl SqliteDatabase {
    /// Read the current library binding and stable local device identity.
    pub fn current_sync_configuration(&self) -> Result<Option<SyncConfiguration>, Error> {
        self.with_reader(|connection| {
            type ConfigurationRow = (String, String, i64, String, Option<String>, String, String, i64);
            let row: Option<ConfigurationRow> = connection
                .query_row(
                    "SELECT b.library_id,b.authority_id,b.epoch,b.role,b.local_root_uuid,d.value,b.session_intent,b.host_log_truncation FROM sync_binding b JOIN device_state d ON d.key='device_id' WHERE b.singleton=1",
                    [],
                    |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?,row.get(7)?)),
                )
                .optional()
                .map_err(storage)?;
            row.map(|(library, authority, epoch, role, root, device, intent, truncation)| {
                let parse = |value: &str, field: &str| {
                    Uuid::parse_str(value).map_err(|_| Error::InvariantViolation {
                        why: format!("invalid {field} in sync configuration"),
                    })
                };
                let root = root.ok_or_else(|| Error::conflict("sync binding has no local root"))?;
                Ok(SyncConfiguration {
                    binding: SyncBinding {
                        library_id: LibraryId::from_uuid(parse(&library, "library id")?),
                        authority_id: AuthorityId::from_uuid(parse(&authority, "authority id")?),
                        epoch: Epoch::from_u64(u64::try_from(epoch).map_err(storage)?),
                    },
                    host: match role.as_str() {
                        "host" => true,
                        "replica" => false,
                        _ => return Err(Error::InvariantViolation { why: "invalid sync role".to_owned() }),
                    },
                    local_root: LibraryRootId::from_uuid(parse(&root, "local root id")?),
                    local_device: DeviceId::from_uuid(parse(&device, "device id")?),
                    session_intent: SyncSessionIntent::parse(&intent).ok_or_else(|| Error::InvariantViolation {
                        why: "invalid sync session intent".to_owned(),
                    })?,
                    host_log_truncation: truncation != 0,
                })
            })
            .transpose()
        })
    }

    /// Turn the independent host online-log truncation switch on or off.
    /// Disabling stops new deletions but keeps any baseline already committed.
    pub fn set_host_log_truncation(&self, enabled: bool) -> Result<(), Error> {
        self.writer.run(move |connection| {
            let changed = connection
                .execute(
                    "UPDATE sync_binding SET host_log_truncation=?1, updated_at=?2 WHERE singleton=1 AND role='host'",
                    params![i32::from(enabled), super::super::support::now_ms()],
                )
                .map_err(storage)?;
            if changed == 0 {
                return Err(Error::conflict(
                    "host log truncation requires an active host binding",
                ));
            }
            Ok(())
        })
    }

    /// Persist an explicit user lifecycle transition for the selected root.
    pub fn set_sync_session_intent(&self, intent: SyncSessionIntent) -> Result<(), Error> {
        self.writer.run(move |connection| {
            let changed = connection
                .execute(
                    "UPDATE sync_binding SET session_intent=?1, updated_at=?2 WHERE singleton=1",
                    rusqlite::params![intent.as_str(), super::super::support::now_ms()],
                )
                .map_err(storage)?;
            if changed == 0 {
                return Err(Error::conflict(
                    "sync session intent requires an active binding",
                ));
            }
            Ok(())
        })
    }

    pub fn authorized_sync_peer_handles(&self) -> Result<Vec<(DeviceId, String)>, Error> {
        self.authorized_sync_peer_credentials().map(|peers| {
            peers
                .into_iter()
                .map(|peer| (peer.device, peer.handle))
                .collect()
        })
    }

    /// List vault references together with the exact current authorization instance.
    pub fn authorized_sync_peer_credentials(&self) -> Result<Vec<AuthorizedPeerCredential>, Error> {
        self.with_reader(|connection| {
            let binding: Option<String> = connection
                .query_row(
                    "SELECT library_id FROM sync_binding WHERE singleton=1 AND role='host'",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage)?;
            let Some(library) = binding else {
                return Ok(Vec::new());
            };
            let mut statement = connection
                .prepare("SELECT device_id,credential_handle,authorization_generation FROM sync_peers WHERE library_id=?1 AND revoked_at IS NULL ORDER BY authorized_at,device_id")
                .map_err(storage)?;
            let rows = statement
                .query_map(params![library], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, [u8; 16]>(2)?))
                })
                .map_err(storage)?;
            rows.map(|row| {
                let (device, handle, generation) = row.map_err(storage)?;
                let device = Uuid::parse_str(&device).map_err(storage)?;
                Ok(AuthorizedPeerCredential { device: DeviceId::from_uuid(device), handle, generation })
            })
            .collect()
        })
    }

    /// Return display names and identities for currently authorized peers.
    pub fn authorized_sync_peers(&self) -> Result<Vec<(DeviceId, String)>, Error> {
        self.with_reader(|connection| {
            let library: Option<String> = connection
                .query_row(
                    "SELECT library_id FROM sync_binding WHERE singleton=1 AND role='host'",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage)?;
            let Some(library) = library else {
                return Ok(Vec::new());
            };
            let mut statement = connection
                .prepare("SELECT device_id,display_name FROM sync_peers WHERE library_id=?1 AND revoked_at IS NULL ORDER BY authorized_at,device_id")
                .map_err(storage)?;
            let rows = statement
                .query_map(params![library], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(storage)?;
            rows.map(|row| {
                let (device, name) = row.map_err(storage)?;
                let device = Uuid::parse_str(&device).map_err(storage)?;
                Ok((DeviceId::from_uuid(device), name))
            })
            .collect()
        })
    }

    /// Read the newest published log checkpoint for this exact host binding.
    /// Pending commits are intentionally excluded; startup recovery repairs
    /// them before the host starts serving.
    pub fn latest_published_sync_checkpoint(
        &self,
        binding: SyncBinding,
    ) -> Result<CommitCheckpoint, Error> {
        self.with_reader(|connection| {
            let row: Option<(i64, Vec<u8>)> = connection
                .query_row(
                    "SELECT commit_seq,commit_digest FROM sync_commits WHERE library_id=?1 AND authority_id=?2 AND epoch=?3 AND publication_state='published' ORDER BY commit_seq DESC LIMIT 1",
                    params![binding.library_id.as_uuid().to_string(),binding.authority_id.as_uuid().to_string(),i64::try_from(binding.epoch.as_u64()).map_err(storage)?],
                    |row| Ok((row.get(0)?,row.get(1)?)),
                )
                .optional()
                .map_err(storage)?;
            // After a reclaimed prefix the newest published suffix row may be
            // gone; the folded baseline is then the durable anchor.
            let baseline: Option<(i64, Vec<u8>)> = connection
                .query_row(
                    "SELECT commit_seq,commit_digest FROM sync_snapshot_baselines WHERE library_id=?1 AND authority_id=?2 AND epoch=?3",
                    params![binding.library_id.as_uuid().to_string(),binding.authority_id.as_uuid().to_string(),i64::try_from(binding.epoch.as_u64()).map_err(storage)?],
                    |row| Ok((row.get(0)?,row.get(1)?)),
                )
                .optional()
                .map_err(storage)?;
            let newest = match (row, baseline) {
                (Some(published), Some(baseline)) => {
                    Some(if published.0 >= baseline.0 { published } else { baseline })
                }
                (published, baseline) => published.or(baseline),
            };
            match newest {
                Some((sequence, digest)) => Ok(CommitCheckpoint {
                    binding,
                    sequence: CommitSeq::from_u64(u64::try_from(sequence).map_err(storage)?),
                    digest: digest.try_into().map_err(|_| Error::InvariantViolation {
                        why: "invalid published sync digest length".to_owned(),
                    })?,
                }),
                None => Ok(CommitCheckpoint {
                    binding,
                    sequence: CommitSeq::GENESIS,
                    digest: [0; 32],
                }),
            }
        })
    }
}
