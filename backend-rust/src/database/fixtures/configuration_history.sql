-- 로그인한 교사 한 명과 유효한 테스트 세션을 만든다.
INSERT INTO users (id, name, account_type, status)
VALUES (1, '테스트 교사', 'TEACHER', 'ACTIVE');

INSERT INTO user_sessions (user_id, token_hash, expires_at)
VALUES (1, sha256(convert_to('history-test-session', 'UTF8')), now() + interval '1 hour');

-- OJ는 리비전 2에서 설정을 비웠고, 기숙사는 아직 리비전 1이다.
INSERT INTO services (id, code, name, configuration, configuration_revision)
VALUES (101, 'oj', 'OJ', NULL, 2),
       (102, 'dorm', '기숙사', 'false'::jsonb, 1);

INSERT INTO service_configuration_versions (service_id, revision, configuration, changed_by)
VALUES (101, 1, 'true'::jsonb, 1),
       (101, 2, NULL, 1),
       (102, 1, 'false'::jsonb, 1);

-- 교사에게 OJ(101)의 설정 읽기 권한만 준다.
INSERT INTO permissions (service_id, code, name)
VALUES (101, 'service.101.configuration.read', 'OJ 설정 읽기');

INSERT INTO user_permissions (user_id, permission_id, effect)
SELECT 1, id, 'ALLOW' FROM permissions WHERE code = 'service.101.configuration.read';
