WITH scoped AS (
 SELECT c.*, (s.class_id IS NOT NULL AND c.status='ENROLLED') AS visible
 FROM roster_changes c
 LEFT JOIN service_roster_scopes s ON s.class_id=c.class_id AND s.service_id=$1
 WHERE c.cursor_value>$2 AND c.cursor_value<=$3 AND (s.class_id IS NOT NULL OR EXISTS (
    SELECT FROM service_roster_scopes old WHERE old.service_id=$1 AND old.class_id=c.previous_class))
 ORDER BY c.cursor_value LIMIT $4
)
SELECT cursor_value,enrollment_id,revision,visible,
 CASE WHEN visible THEN student_id END AS student_id, CASE WHEN visible THEN academic_year END AS academic_year,
 CASE WHEN visible THEN class_id END AS class_id, CASE WHEN visible THEN student_number END AS student_number,
 CASE WHEN visible THEN status END AS status
FROM scoped ORDER BY cursor_value
