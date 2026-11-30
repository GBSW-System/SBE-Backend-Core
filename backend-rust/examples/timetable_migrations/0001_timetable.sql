-- 시간표 서비스 전용 DB. 학생 이름·연락처는 복제하지 않는다.
CREATE TABLE received_class_events (
    event_id UUID PRIMARY KEY,
    received_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp()
);

CREATE TABLE timetable_placements (
    student_id BIGINT NOT NULL CHECK (student_id > 0),
    academic_year INTEGER NOT NULL CHECK (academic_year BETWEEN 1 AND 9999),
    class_id BIGINT NOT NULL CHECK (class_id > 0),
    revision BIGINT NOT NULL CHECK (revision > 0),
    PRIMARY KEY (student_id, academic_year)
);
