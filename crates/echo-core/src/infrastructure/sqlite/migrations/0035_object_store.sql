-- Private facts share the atomic projection and root reset of retained records.
-- Only bound directories contribute rows. Scope and fact type are independently
-- searchable, including when history for multiple writers is still retained.
CREATE INDEX object_store_recovery
ON library_recovery_records(
    library_root_uuid,
    json_extract(envelope_json, '$.payload.scope.shared'),
    json_extract(envelope_json, '$.payload.scope.writer'),
    json_extract(envelope_json, '$.payload.body.fact')
)
WHERE row_kind='state' AND json_extract(envelope_json, '$.kind')='object_store';
