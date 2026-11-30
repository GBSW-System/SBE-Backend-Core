-- 서비스 한 곳의 전용 DB이다. 체크포인트와 데이터 페이지를 항상 같은 트랜잭션으로 반영한다.
CREATE TABLE timetable_roster_checkpoint (
    singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
    snapshot_id uuid,
    snapshot_expires_at timestamptz,
    watermark bigint NOT NULL DEFAULT 0 CHECK(watermark >= 0),
    page_cursor bigint NOT NULL DEFAULT 0 CHECK(page_cursor >= 0),
    published boolean NOT NULL DEFAULT false,
    CHECK ((snapshot_id IS NULL) = (snapshot_expires_at IS NULL)),
    CHECK (NOT published OR snapshot_id IS NOT NULL)
);
INSERT INTO timetable_roster_checkpoint DEFAULT VALUES;

CREATE TABLE timetable_roster_rows (
    enrollment_id bigint PRIMARY KEY CHECK(enrollment_id > 0),
    revision bigint NOT NULL CHECK(revision >= 0),
    student_id bigint CHECK(student_id > 0),
    academic_year integer,
    class_id bigint CHECK(class_id > 0),
    student_number integer CHECK(student_number BETWEEN 1 AND 65535),
    status text,
    CHECK ((student_id IS NULL AND academic_year IS NULL AND class_id IS NULL AND student_number IS NULL AND status IS NULL)
        OR (student_id IS NOT NULL AND academic_year IS NOT NULL AND class_id IS NOT NULL AND status IS NOT NULL AND status = 'ENROLLED'))
);
CREATE TABLE timetable_roster_stage (LIKE timetable_roster_rows INCLUDING ALL);
CREATE VIEW timetable_roster_live AS
SELECT r.* FROM timetable_roster_rows r CROSS JOIN timetable_roster_checkpoint c
WHERE c.published AND c.snapshot_expires_at > statement_timestamp() AND r.student_id IS NOT NULL;
