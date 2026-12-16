-- 위임 대상을 확인하는 권한과 본인의 날짜별 학급을 조회하는 권한을 분리한다.
ALTER TABLE permissions
    ADD COLUMN delegation_self_placements boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT self_placement_service_scope CHECK (
        NOT delegation_self_placements OR (
            is_system AND service_id IS NULL
            AND starts_with(code COLLATE "C", 'service-account.')
            AND code <> 'service-account.roster.delegated'
        )
    );

UPDATE permissions SET delegation_self_placements = true
WHERE code = 'service-account.timetable.self' AND is_system AND service_id IS NULL;

INSERT INTO permissions(code, name, is_system, delegation_enabled, delegation_self_placements)
VALUES ('service-account.academic.placements.self', '본인 학급 배정 조회', true, true, true);

-- 정책을 확대한 경우 기존 위임 토큰이 새 개인정보 권한까지 획득하지 않도록 한다.
ALTER TABLE user_delegations ADD COLUMN self_placements boolean NOT NULL DEFAULT false;
UPDATE user_delegations SET self_placements = true WHERE scope = 'timetable.self';

-- 발급·사용 시점에 분류를 고정해 권한 회수나 카탈로그 삭제가 과거 감사의 마스킹을 바꾸지 않게 한다.
ALTER TABLE audit_logs ADD COLUMN private_delegation boolean NOT NULL DEFAULT false;
UPDATE audit_logs SET private_delegation = true
WHERE action IN ('delegation.used', 'delegation.issued')
  AND resource_type IN ('timetable.self', 'roster.delegated');

CREATE FUNCTION classify_delegation_audit() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- 학급 ID가 있는 위임은 항상 보호한다. 본인 배정 조회는 미배정 상태에서도 접근 이력이다.
    NEW.private_delegation := NEW.resource_id IS NOT NULL OR EXISTS (
        SELECT FROM permissions
        WHERE code COLLATE "C" = 'service-account.' || NEW.resource_type COLLATE "C"
          AND delegation_self_placements
    );
    RETURN NEW;
END;
$$;

CREATE TRIGGER classify_delegation_audit
BEFORE INSERT ON audit_logs
FOR EACH ROW WHEN (NEW.action IN ('delegation.used', 'delegation.issued'))
EXECUTE FUNCTION classify_delegation_audit();
