SELECT id, actor_user_id, (data->>'user_id')::bigint AS user_id, action, resource_type,
       resource_id::bigint, request_id::text, floor(extract(epoch FROM created_at))::bigint AS occurred_at
FROM audit_logs
WHERE actor_type = 'USER' AND event_type = 'ADMINISTRATIVE' AND result = 'SUCCESS'
  AND service_id IS NULL
  AND ((resource_type = 'role' AND action IN ('role.granted', 'role.revoked'))
    OR (resource_type = 'permission' AND action IN ('permission.allowed', 'permission.denied', 'permission.cleared')))
  AND ($1::bigint IS NULL OR id < $1)
  AND ($2::bigint IS NULL OR data->>'user_id' = $2::bigint::text)
ORDER BY id DESC
LIMIT $3
