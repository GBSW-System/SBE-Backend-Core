SELECT EXISTS (
    SELECT FROM permissions p
    LEFT JOIN user_permissions up ON up.permission_id=p.id AND up.user_id=$1
        AND up.assigned_at<=statement_timestamp() AND (up.expires_at IS NULL OR up.expires_at>statement_timestamp())
    WHERE p.code='core.access.manage' AND p.service_id IS NULL AND p.is_system AND p.is_active
      AND CASE WHEN up.user_id IS NOT NULL THEN up.effect='ALLOW' AND up.expires_at IS NULL ELSE EXISTS (
        SELECT FROM user_roles ur JOIN roles r ON r.id=ur.role_id AND r.is_active
          JOIN role_permissions rp ON rp.role_id=r.id AND rp.permission_id=p.id
        WHERE ur.user_id=$1 AND ur.assigned_at<=statement_timestamp() AND ur.expires_at IS NULL
      ) END
)
