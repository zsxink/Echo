-- Writer turnover does not split the identity of an already confirmed song.
-- Both inactive and retired pairs remain reserved within this generation.
CREATE UNIQUE INDEX object_identity_local ON library_recovery_records(
    library_root_uuid,
    json_extract(envelope_json,'$.payload.scope.shared'),
    json_extract(envelope_json,'$.payload.scope.generation'),
    json_extract(envelope_json,'$.payload.body.mapping.local')
)
WHERE row_kind='state' AND json_extract(envelope_json,'$.kind')='object_store'
    AND json_extract(envelope_json,'$.payload.body.fact')='identity';

CREATE UNIQUE INDEX object_identity_shared ON library_recovery_records(
    library_root_uuid,
    json_extract(envelope_json,'$.payload.scope.shared'),
    json_extract(envelope_json,'$.payload.scope.generation'),
    json_extract(envelope_json,'$.payload.body.mapping.shared')
)
WHERE row_kind='state' AND json_extract(envelope_json,'$.kind')='object_store'
    AND json_extract(envelope_json,'$.payload.body.fact')='identity';
