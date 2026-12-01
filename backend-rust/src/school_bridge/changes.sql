WITH scoped AS (
 SELECT c.*, (s.class_id IS NOT NULL AND c.status='ENROLLED') AS visible
 FROM roster_changes c
 LEFT JOIN service_roster_scopes s ON s.class_id=c.class_id AND s.service_id=$1
 JOIN academic_years y ON y.year=c.academic_year AND (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date BETWEEN y.start_date AND y.end_date
 WHERE c.cursor_value>$2 AND ((s.class_id IS NOT NULL AND c.status='ENROLLED') OR EXISTS (
    SELECT FROM service_roster_scopes old WHERE old.service_id=$1 AND old.class_id=c.previous_class))
 ORDER BY c.cursor_value LIMIT $4
)
SELECT ($3::bigint+row_number() OVER (ORDER BY scoped.cursor_value)) AS cursor_value,scoped.cursor_value AS private_cursor,enrollment_id,revision,visible,
 CASE WHEN visible THEN student_id END AS student_id, CASE WHEN visible THEN academic_year END AS academic_year,
 CASE WHEN visible THEN class_id END AS class_id, CASE WHEN visible THEN student_number END AS student_number,
 CASE WHEN visible THEN status END AS status
FROM scoped ORDER BY scoped.cursor_value
