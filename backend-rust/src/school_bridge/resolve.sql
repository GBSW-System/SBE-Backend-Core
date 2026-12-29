-- 정책·서비스·계정 잠금 후 새 스냅샷에서 서비스 권한과 위임을 함께 읽는다.
-- 계정 권한이 있어도 위임이 다른 서비스, 세션, 범위, 학급에 속하면 사용자 정보는 반환하지 않는다.
SELECT subject.user_id, subject.token_hash, subject.is_student
FROM service_account_permissions g
LEFT JOIN (
    SELECT s.user_id, s.token_hash, u.account_type = 'STUDENT' AS is_student
    FROM user_delegations d
    JOIN user_sessions s ON s.id = d.session_id
    JOIN users u ON u.id = s.user_id
    WHERE d.token_hash = $3 AND d.service_id = $4 AND d.scope = $5
      AND d.class_id IS NOT DISTINCT FROM $6 AND d.self_placements = $7
      AND (d.class_id IS NULL OR d.scope_revision = $8)
      AND d.expires_at > statement_timestamp()
      AND s.revoked_at IS NULL AND s.expires_at > statement_timestamp()
      AND u.status = 'ACTIVE'
    FOR SHARE OF s,u
) subject ON TRUE
WHERE g.service_account_id = $1 AND g.permission_id = $2
