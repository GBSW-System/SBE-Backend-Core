-- 계정·서비스 상태 변경 또는 토큰 교체와 직렬화한다.
-- 대기 중 변경된 계정 권한은 이 잠금을 얻은 뒤 다음 SQL 문에서 검사해야 한다.
SELECT a.service_id, a.id AS account_id, a.credential_revision,
       s.lifecycle_revision, s.roster_scope_revision
FROM service_accounts a JOIN services s ON s.id = a.service_id
WHERE a.token_hash = $1 AND a.status = 'ACTIVE' AND s.status = 'ACTIVE'
FOR SHARE OF s,a
