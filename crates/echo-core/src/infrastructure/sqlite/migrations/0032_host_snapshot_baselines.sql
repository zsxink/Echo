-- Folded published-log prefixes, separate from expiring transfer sessions.
-- Object records have no resource-retention references of their own.
CREATE TABLE sync_snapshot_baselines (
    library_id TEXT NOT NULL,
    authority_id TEXT NOT NULL,
    epoch INTEGER NOT NULL CHECK (epoch > 0),
    evidence_version INTEGER NOT NULL CHECK (evidence_version > 0),
    commit_seq INTEGER NOT NULL CHECK (commit_seq > 0),
    commit_digest BLOB NOT NULL CHECK (length(commit_digest) = 32),
    record_count INTEGER NOT NULL CHECK (record_count > 0),
    PRIMARY KEY (library_id, authority_id, epoch)
);

CREATE TABLE sync_snapshot_baseline_records (
    library_id TEXT NOT NULL,
    authority_id TEXT NOT NULL,
    epoch INTEGER NOT NULL,
    object_key TEXT NOT NULL,
    record_json TEXT NOT NULL,
    PRIMARY KEY (library_id, authority_id, epoch, object_key),
    FOREIGN KEY (library_id, authority_id, epoch)
        REFERENCES sync_snapshot_baselines(library_id, authority_id, epoch) ON DELETE CASCADE
);

-- Match the archive and recovery clone layout introduced by migrations 0020
-- and 0021. Those migrations are already released and remain immutable.
CREATE TABLE archived_sync_snapshot_baselines AS
    SELECT CAST('' AS TEXT) AS context_root, live.* FROM sync_snapshot_baselines live WHERE 0;
CREATE INDEX archived_sync_snapshot_baselines_root ON archived_sync_snapshot_baselines(context_root);
CREATE TABLE archived_sync_snapshot_baseline_records AS
    SELECT CAST('' AS TEXT) AS context_root, live.* FROM sync_snapshot_baseline_records live WHERE 0;
CREATE INDEX archived_sync_snapshot_baseline_records_root ON archived_sync_snapshot_baseline_records(context_root);

CREATE TABLE recovery_sync_snapshot_baselines AS
    SELECT CAST('' AS TEXT) AS recovery_id, live.* FROM sync_snapshot_baselines live WHERE 0;
CREATE INDEX recovery_sync_snapshot_baselines_id ON recovery_sync_snapshot_baselines(recovery_id);
CREATE TABLE recovery_sync_snapshot_baseline_records AS
    SELECT CAST('' AS TEXT) AS recovery_id, live.* FROM sync_snapshot_baseline_records live WHERE 0;
CREATE INDEX recovery_sync_snapshot_baseline_records_id ON recovery_sync_snapshot_baseline_records(recovery_id);
