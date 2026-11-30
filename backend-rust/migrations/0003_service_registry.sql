-- 설정 버전과 서비스 자체의 상태 버전은 별도 자원이다.
ALTER TABLE services ADD COLUMN lifecycle_revision BIGINT NOT NULL DEFAULT 0 CHECK (lifecycle_revision >= 0);
ALTER TABLE service_accounts ADD COLUMN token_hash BYTEA UNIQUE CHECK (octet_length(token_hash) = 32);

-- 기존 설치에서 ID를 직접 지정했을 수 있다. 신규 등록은 해당 테이블의 최대 ID 다음부터 진행한다.
SELECT setval(pg_get_serial_sequence('services', 'id'), max(id), true)
FROM services
HAVING max(id) >= COALESCE(pg_sequence_last_value(pg_get_serial_sequence('services', 'id')::regclass), 1);
SELECT setval(pg_get_serial_sequence('service_accounts', 'id'), max(id), true)
FROM service_accounts
HAVING max(id) >= COALESCE(pg_sequence_last_value(pg_get_serial_sequence('service_accounts', 'id')::regclass), 1);

LOCK TABLE permissions IN SHARE ROW EXCLUSIVE MODE;
SELECT setval(pg_get_serial_sequence('permissions', 'id'), max(id), true)
FROM permissions
HAVING max(id) >= COALESCE(pg_sequence_last_value(pg_get_serial_sequence('permissions', 'id')::regclass), 1);

INSERT INTO permissions (code, name, is_system) VALUES
    ('core.services.manage', '교내 서비스 등록과 계정 관리', TRUE),
    ('service-account.configuration.read', '서비스 계정 자신의 설정 조회', TRUE),
    ('service-account.events.consume', '서비스 계정의 구독 이벤트 수신', TRUE),
    ('service-account.jobs.schedule', '서비스 계정의 작업 예약 및 취소', TRUE);
