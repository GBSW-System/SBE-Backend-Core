-- 필요한 그룹만 재검사한다. 미존재/타 서비스(행 없음), 회수(false), 빈 명단(true,NULL)을 구분한다.
WITH selection AS MATERIALIZED (
    -- 원 교사와 조회 교사 모두 수동 지정의 근거를 포함한 전체 공유 범위를 가져야 한다.
    SELECT s.*,g.custom_only,
           CASE WHEN NOT g.allowed THEN false
                WHEN $5::bigint IS NULL OR $5=s.teacher_id THEN true
                ELSE (SELECT count(*)=cardinality(s.required_group_ids)
                      FROM directory_visible($5,s.service_id)
                      WHERE group_id=ANY(s.required_group_ids))
           END AS allowed
    FROM directory_selections s CROSS JOIN LATERAL (
        SELECT count(*)=cardinality(s.required_group_ids) AS allowed, bool_and(kind='CUSTOM') AS custom_only
        FROM directory_visible(s.teacher_id,s.service_id) WHERE group_id=ANY(s.required_group_ids)
    ) g
    WHERE s.id=$1 AND s.service_id=$2
)
SELECT s.allowed,page.id,page.name FROM selection s
LEFT JOIN LATERAL (
    SELECT u.id,u.name FROM (
        SELECT user_id FROM directory_fixed_members WHERE selection_id=s.id AND user_id>$3
        UNION
        SELECT user_id FROM directory_custom_members
        WHERE s.mode='SYNC' AND s.custom_only AND group_id=ANY(s.group_ids) AND user_id>$3
        UNION
        SELECT user_id FROM directory_memberships
        WHERE s.mode='SYNC' AND NOT s.custom_only AND group_id=ANY(s.group_ids) AND user_id>$3
    ) members JOIN users u ON u.id=members.user_id AND u.status='ACTIVE'
    WHERE s.allowed AND NOT u.id=ANY(s.excluded_ids)
    ORDER BY u.id LIMIT $4
) page ON true
ORDER BY page.id
