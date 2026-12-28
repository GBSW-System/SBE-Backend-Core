-- 승인 판정과 실제 구성원을 한 시점에서 읽는다. 승인된 빈 명단도 한 행으로 구분한다.
WITH scope AS MATERIALIZED (
    SELECT COALESCE(array_agg(group_id),'{}'::bigint[]) AS ids, bool_and(kind='CUSTOM') AS custom_only
    FROM directory_visible($1,$2) WHERE $3::bigint IS NULL OR group_id=$3
)
SELECT $3 IS NULL OR cardinality(s.ids)>0 AS allowed,page.id,page.name
FROM scope s LEFT JOIN LATERAL (
    SELECT u.id,u.name
    FROM (
        SELECT user_id FROM directory_custom_members
        WHERE s.custom_only AND group_id=ANY(s.ids) AND user_id>$5
        UNION
        SELECT user_id FROM directory_memberships
        WHERE NOT s.custom_only AND group_id=ANY(s.ids) AND user_id>$5
    ) candidates
    JOIN users u ON u.id=candidates.user_id AND u.status='ACTIVE'
    -- 검색어는 리터럴이다. 학번은 한 번만 대조하고 응답에는 담지 않는다.
    WHERE $4='' OR strpos(lower(u.name COLLATE "C"),lower($4 COLLATE "C"))>0
       OR u.id::text=$4 OR u.id=(SELECT user_id FROM student_profiles WHERE student_id=$4)
    ORDER BY u.id LIMIT $6
) page ON true
ORDER BY page.id
