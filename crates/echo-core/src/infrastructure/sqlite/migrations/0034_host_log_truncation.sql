-- Independent, default-off host switch controlling only online log deletion.
-- Verification and applied-checkpoint reporting stay available while disabled.
ALTER TABLE sync_binding ADD COLUMN host_log_truncation INTEGER NOT NULL DEFAULT 0
    CHECK(host_log_truncation IN (0,1));

ALTER TABLE archived_sync_binding ADD COLUMN host_log_truncation INTEGER NOT NULL DEFAULT 0
    CHECK(host_log_truncation IN (0,1));

ALTER TABLE recovery_sync_binding ADD COLUMN host_log_truncation INTEGER NOT NULL DEFAULT 0
    CHECK(host_log_truncation IN (0,1));
