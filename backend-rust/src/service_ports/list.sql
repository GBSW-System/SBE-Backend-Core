WITH page AS (
    SELECT l.id, l.service_id, l.instance_id, l.expires_at, s.code::text AS service_code
    FROM service_port_leases l
    JOIN services s ON s.id = l.service_id AND s.status = 'ACTIVE'
        AND s.lifecycle_revision = l.lifecycle_revision
    JOIN service_accounts a ON a.id = l.account_id AND a.service_id = s.id
        AND a.status = 'ACTIVE' AND a.credential_revision = l.credential_revision
    WHERE l.id > $1 AND l.expires_at > statement_timestamp()
      AND EXISTS (
          SELECT FROM service_account_permissions g
          JOIN permissions p ON p.id = g.permission_id
          WHERE g.service_account_id = a.id AND p.code = 'service-account.ports.report'
            AND p.service_id IS NULL AND p.is_active AND p.is_system
      )
    ORDER BY l.id LIMIT $2
)
SELECT i.id, i.service_id, i.service_code, i.instance_id,
       floor(extract(epoch FROM i.expires_at))::bigint AS expires_at,
       array_agg(p.protocol::text ORDER BY p.protocol, p.port) AS protocols,
       array_agg(p.port ORDER BY p.protocol, p.port) AS ports
FROM page i JOIN service_instance_ports p ON p.lease_id = i.id
GROUP BY i.id, i.service_id, i.service_code, i.instance_id, i.expires_at
ORDER BY i.id
