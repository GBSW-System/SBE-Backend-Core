INSERT INTO users (id, name, account_type, status)
VALUES (2, '복원 교사', 'TEACHER', 'ACTIVE');

INSERT INTO user_sessions (user_id, token_hash, expires_at)
VALUES (2, sha256(convert_to('restore-test-session', 'UTF8')), now() + interval '1 hour');

INSERT INTO permissions (service_id, code, name)
VALUES (101, 'service.101.configuration.write', 'OJ 설정 쓰기');

INSERT INTO user_permissions (user_id, permission_id, effect)
SELECT 2, id, 'ALLOW' FROM permissions WHERE code = 'service.101.configuration.write';
