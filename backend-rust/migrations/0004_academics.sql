-- 수동으로 가져온 ID까지 생성기가 건너뛰게 한다. 이미 앞선 시퀀스는 유지한다.
LOCK TABLE users, user_history, semesters, school_classes, enrollments, event_outbox
    IN SHARE ROW EXCLUSIVE MODE;
DO $$
DECLARE
    target regclass;
    seq regclass;
    high bigint;
BEGIN
    FOREACH target IN ARRAY ARRAY['users','user_history','semesters','school_classes','enrollments','event_outbox']::regclass[]
    LOOP
        seq := pg_get_serial_sequence(target::text,'id')::regclass;
        EXECUTE format('SELECT max(id) FROM %s', target) INTO high;
        IF high >= COALESCE(pg_sequence_last_value(seq), 1) THEN
            PERFORM setval(seq, high, true);
        END IF;
    END LOOP;
END
$$;

INSERT INTO permissions (code, name, is_system)
VALUES ('core.academics.manage', '학사 정보 및 반 배정 관리', TRUE);

ALTER TABLE enrollments ADD COLUMN placement_revision BIGINT NOT NULL DEFAULT 0
    CHECK (placement_revision >= 0);

CREATE TABLE enrollment_placement_history (
    enrollment_id BIGINT NOT NULL REFERENCES enrollments(id) ON DELETE RESTRICT,
    revision BIGINT NOT NULL CHECK (revision > 0),
    class_id BIGINT REFERENCES school_classes(id) ON DELETE RESTRICT,
    student_number INTEGER CHECK (student_number BETWEEN 1 AND 65535),
    status enrollments_status_type NOT NULL,
    effective_date DATE,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    actor_user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
    PRIMARY KEY (enrollment_id, revision)
);

-- 기존 행은 현재 상태만 알 수 있다. 과거 반 이동일·작업자를 추정하지 않는다.
UPDATE enrollments SET placement_revision = 1;
INSERT INTO enrollment_placement_history (enrollment_id, revision, class_id, student_number, status)
SELECT id, placement_revision, class_id, student_number, status FROM enrollments;
