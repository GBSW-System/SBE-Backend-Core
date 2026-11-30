-- 권한 카탈로그만 등록한다. 최초 관리자의 권한은 운영자가 개별 계정에 부여한다.
-- 기존 권한과 코드가 충돌하면 마이그레이션을 중단해 기존 부여 관계를 확인한다.
-- 초기 데이터에 명시적인 ID가 있으면 새 권한이 그 ID와 충돌하지 않게 한다.
LOCK TABLE permissions IN SHARE ROW EXCLUSIVE MODE;
SELECT setval(pg_get_serial_sequence('permissions', 'id'), max(id), true)
FROM permissions
HAVING max(id) >= COALESCE(pg_sequence_last_value(pg_get_serial_sequence('permissions', 'id')::regclass), 1);

INSERT INTO permissions (code, name, is_system)
VALUES ('core.access.manage', '사용자 역할 및 권한 관리', TRUE),
       ('core.access.audit.read', '역할 및 권한 변경 이력 조회', TRUE);
