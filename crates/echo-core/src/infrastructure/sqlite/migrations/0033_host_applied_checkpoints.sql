-- Independent authorization instances prevent a repeated secure-store slot
-- name from reusing a previously recorded watermark.
ALTER TABLE sync_peers ADD COLUMN authorization_generation BLOB;
ALTER TABLE archived_sync_peers ADD COLUMN authorization_generation BLOB;
ALTER TABLE recovery_sync_peers ADD COLUMN authorization_generation BLOB;
UPDATE sync_peers SET authorization_generation=randomblob(16);
UPDATE archived_sync_peers SET authorization_generation=randomblob(16);
UPDATE recovery_sync_peers SET authorization_generation=randomblob(16);

-- A host observes authorized devices' durable progress separately from replica cursors.
CREATE TABLE sync_host_applied_checkpoints (
    local_root_uuid TEXT NOT NULL,
    library_id TEXT NOT NULL,
    authority_id TEXT NOT NULL,
    epoch INTEGER NOT NULL CHECK (epoch > 0),
    device_id TEXT NOT NULL,
    authorization_generation BLOB NOT NULL CHECK (length(authorization_generation) = 16),
    applied_commit_seq INTEGER NOT NULL CHECK (applied_commit_seq > 0),
    applied_digest BLOB NOT NULL CHECK (length(applied_digest) = 32),
    PRIMARY KEY (local_root_uuid, library_id, authority_id, epoch, device_id)
);

CREATE TABLE archived_sync_host_applied_checkpoints AS
    SELECT CAST('' AS TEXT) AS context_root, live.* FROM sync_host_applied_checkpoints live WHERE 0;
CREATE INDEX archived_sync_host_applied_checkpoints_root
    ON archived_sync_host_applied_checkpoints(context_root);

CREATE TABLE recovery_sync_host_applied_checkpoints AS
    SELECT CAST('' AS TEXT) AS recovery_id, live.* FROM sync_host_applied_checkpoints live WHERE 0;
CREATE INDEX recovery_sync_host_applied_checkpoints_id
    ON recovery_sync_host_applied_checkpoints(recovery_id);
