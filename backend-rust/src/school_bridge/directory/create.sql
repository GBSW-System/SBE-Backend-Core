-- 권한, 수동 지정의 근거 그룹과 고정 명단을 같은 DB 스냅숏에서 확정한다.
WITH allowed AS MATERIALIZED (
    SELECT group_id FROM directory_visible($1,$2)
), manual AS MATERIALIZED (
    SELECT DISTINCT ON (u.id) u.id AS user_id,m.group_id
    FROM users u CROSS JOIN LATERAL directory_groups_of(u.id) m
    JOIN allowed a USING(group_id)
    WHERE u.id=ANY($4) AND u.status='ACTIVE'
    ORDER BY u.id,(m.group_id=ANY($3)) DESC,m.group_id
), saved AS (
    INSERT INTO directory_selections(id,teacher_id,service_id,mode,group_ids,required_group_ids,excluded_ids)
    SELECT $7,$1,$2,$6,$3,ARRAY(SELECT unnest($3::bigint[]) UNION SELECT group_id FROM manual),$5
    WHERE $3::bigint[] <@ ARRAY(SELECT group_id FROM allowed)
      AND $4::bigint[] <@ ARRAY(SELECT user_id FROM manual)
    RETURNING id
), fixed AS (
    INSERT INTO directory_fixed_members(selection_id,user_id)
    SELECT saved.id,m.user_id FROM saved CROSS JOIN (
        SELECT user_id FROM manual
        UNION
        SELECT d.user_id FROM directory_memberships d JOIN users u ON u.id=d.user_id AND u.status='ACTIVE'
        WHERE $6='SNAPSHOT' AND d.group_id=ANY($3)
    ) m WHERE NOT m.user_id=ANY($5)
)
SELECT id FROM saved
