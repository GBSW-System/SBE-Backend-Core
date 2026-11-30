INSERT INTO users (id, name, account_type, status)
VALUES (21, '권한 관리자', 'OFFICIAL', 'ACTIVE'),
       (22, '대상 사용자', 'TEACHER', 'ACTIVE'),
       (23, '감사 담당자', 'OFFICIAL', 'ACTIVE');

INSERT INTO user_sessions (user_id, token_hash, expires_at)
SELECT id, sha256(convert_to('access-test-' || id::text, 'UTF8')), now() + interval '1 hour'
FROM users WHERE id IN (21, 22, 23);

INSERT INTO user_permissions (user_id, permission_id)
SELECT 21, id FROM permissions WHERE code = 'core.access.manage'
UNION ALL SELECT 23, id FROM permissions WHERE code = 'core.access.audit.read';

INSERT INTO services (id, code, name) VALUES (51, 'test-service', '설정 테스트');
INSERT INTO permissions (id, service_id, code, name)
VALUES (81, 51, 'service.51.configuration.read', '설정 조회');
INSERT INTO roles (id, code, name) VALUES (91, 'reader', '설정 조회 역할');
INSERT INTO role_permissions (role_id, permission_id) VALUES (91, 81);
