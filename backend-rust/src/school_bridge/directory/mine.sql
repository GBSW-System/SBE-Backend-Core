-- 본인 ID로 후보를 먼저 좁혀 다른 사용자의 명단을 전부 전개하지 않는다.
WITH candidates AS MATERIALIZED (
    SELECT s.id,s.teacher_id,s.required_group_ids FROM directory_fixed_members f
    JOIN directory_selections s ON s.id=f.selection_id
    WHERE f.user_id=$2 AND s.service_id=$1 AND NOT $2=ANY(s.excluded_ids)
    UNION
    SELECT s.id,s.teacher_id,s.required_group_ids FROM directory_selections s
    WHERE s.service_id=$1 AND s.mode='SYNC' AND NOT $2=ANY(s.excluded_ids)
      AND s.group_ids && ARRAY(SELECT group_id FROM directory_groups_of($2))
), access AS MATERIALIZED (
    SELECT teacher_id,ARRAY(SELECT group_id FROM directory_visible(teacher_id,$1)) AS groups
    FROM (SELECT DISTINCT teacher_id FROM candidates) teachers
)
SELECT c.id FROM candidates c JOIN access a USING(teacher_id)
WHERE c.required_group_ids <@ a.groups
  AND EXISTS (SELECT FROM service_accounts sa JOIN service_account_permissions g ON g.service_account_id=sa.id
    JOIN permissions p ON p.id=g.permission_id
    WHERE sa.service_id=$1 AND sa.status='ACTIVE' AND p.is_active AND p.is_system
      AND p.service_id IS NULL AND p.code='service-account.groups.teach')
ORDER BY c.id
