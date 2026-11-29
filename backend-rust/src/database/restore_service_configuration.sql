-- $1: 서비스 ID               $2: 호출자가 마지막으로 확인한 현재 리비전
-- $3: 복원할 원본 리비전       $4: 인증된 작업자의 사용자 ID
WITH restored AS (
    UPDATE services AS s
        SET configuration = source.configuration,
            configuration_revision = s.configuration_revision + 1
        FROM service_configuration_versions AS source
        WHERE s.id = $1
            AND s.configuration_revision = $2  -- 그사이 다른 사람이 수정했다면 0행
            AND source.service_id = s.id       -- 같은 서비스의 이력에서만 복원
            AND source.revision = $3
        RETURNING s.id, s.configuration_revision, s.configuration
)
INSERT INTO service_configuration_versions (
    service_id, revision, configuration, changed_by, restored_from_revision
)
SELECT id, configuration_revision, configuration, $4, $3
FROM restored
RETURNING revision;