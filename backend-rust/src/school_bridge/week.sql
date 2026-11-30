-- 하루마다 그 날 효력이 있는 소속을 고른다. 주중 반 이동도 날짜별로 반영된다.
WITH days AS (
    SELECT $2::date - (extract(isodow FROM $2::date)::int - 1) + offset_day AS day
    FROM generate_series(0,6) AS offsets(offset_day)
)
SELECT d.day, placement.class_id
FROM days d
LEFT JOIN LATERAL (
    SELECT p.class_id FROM enrollments e JOIN academic_years y ON y.year=e.academic_year
    CROSS JOIN LATERAL (
        SELECT class_id,status FROM academic_effective_placements h
        WHERE h.enrollment_id=e.id AND h.known_since<=d.day ORDER BY slot DESC LIMIT 1
    ) p
    WHERE e.student_id=$1 AND d.day BETWEEN y.start_date AND y.end_date AND p.status='ENROLLED'
    ORDER BY y.start_date DESC,e.id DESC LIMIT 1
) placement ON true
ORDER BY d.day
