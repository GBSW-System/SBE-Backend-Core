ALTER TABLE permissions
    ADD COLUMN delegation_enabled boolean NOT NULL DEFAULT false,
    ADD COLUMN delegation_user_permission_id bigint REFERENCES permissions(id) ON DELETE RESTRICT,
    ADD CONSTRAINT permission_delegation_scope CHECK (
        NOT delegation_enabled
        OR (service_id IS NULL AND is_system AND starts_with(code COLLATE "C", 'service-account.'))
    ),
    ADD CONSTRAINT permission_delegation_user_grant CHECK (
        delegation_enabled OR delegation_user_permission_id IS NULL
    );

-- 기존 위임의 범위와 사용자 권한 연결을 카탈로그 정책으로 보존한다.
UPDATE permissions AS scope
SET delegation_enabled = true
WHERE scope.code IN (
    'service-account.roster.delegated',
    'service-account.timetable.self',
    'service-account.meals.read',
    'service-account.dormitory.self',
    'service-account.oj.self'
);

UPDATE permissions AS scope
SET delegation_enabled = true, delegation_user_permission_id = required.id
FROM permissions AS required
WHERE scope.code IN (
    'service-account.timetable.manage',
    'service-account.meals.manage',
    'service-account.dormitory.manage',
    'service-account.oj.manage'
)
AND required.code = 'school.' || substr(scope.code COLLATE "C", length('service-account.') + 1);
