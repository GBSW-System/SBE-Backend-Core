-- 공용 감사 테이블의 이전 레코드는 ID를 자유 텍스트나 JSON으로 저장할 수 있다.
-- CASE 안에서 변환하면 PostgreSQL이 필터를 재정렬해도 잘못된 값이 페이지 조회를 중단하지 않는다.
WITH changes AS (
    SELECT id, actor_user_id, action, resource_type, request_id::text, created_at,
           CASE WHEN pg_input_is_valid(data->>'expires_at_unix_seconds','bigint') THEN (data->>'expires_at_unix_seconds')::bigint END AS expires_at,
           CASE WHEN pg_input_is_valid(resource_id, 'bigint') THEN resource_id::bigint END AS resource_id,
           CASE WHEN pg_input_is_valid(data->>'user_id', 'bigint') THEN (data->>'user_id')::bigint END AS user_id
    FROM audit_logs
    WHERE actor_type = 'USER' AND event_type = 'ADMINISTRATIVE' AND result = 'SUCCESS'
      AND service_id IS NULL AND actor_user_id IS NOT NULL AND pg_input_is_valid(request_id::text, 'uuid')
      AND isfinite(created_at)
      AND ((resource_type = 'role' AND action IN ('role.granted', 'role.revoked'))
        OR (resource_type = 'permission' AND action IN ('permission.allowed', 'permission.denied', 'permission.cleared')))
      AND ($1::bigint IS NULL OR id < $1)
)
SELECT id, actor_user_id, user_id, action, resource_type, resource_id, request_id, expires_at,
       floor(extract(epoch FROM created_at))::bigint AS occurred_at
FROM changes
WHERE user_id > 0 AND resource_id > 0 AND ($2::bigint IS NULL OR user_id = $2)
ORDER BY id DESC
LIMIT $3
