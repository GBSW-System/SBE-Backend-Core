INSERT INTO permissions(code,name,is_system) VALUES
 ('service-account.academic.roster.read','승인된 학급 명단 동기화',TRUE),
 ('service-account.roster.delegated','담임 위임 명단 조회',TRUE),
 ('service-account.timetable.self','본인 시간표',TRUE),
 ('service-account.meals.read','급식 조회',TRUE),
 ('service-account.dormitory.self','본인 기숙사 신청',TRUE),
 ('service-account.timetable.manage','시간표 서비스 운영',TRUE),
 ('school.timetable.manage','시간표 담당자 운영 권한',TRUE),
 ('service-account.meals.manage','급식 서비스 운영',TRUE),
 ('school.meals.manage','급식 담당자 운영 권한',TRUE),
 ('service-account.dormitory.manage','기숙사 서비스 운영',TRUE),
 ('school.dormitory.manage','기숙사 담당자 운영 권한',TRUE),
 ('service-account.oj.manage','OJ 서비스 운영',TRUE),
 ('school.oj.manage','OJ 담당자 운영 권한',TRUE),
 ('service-account.oj.self','본인 OJ 제출',TRUE);

ALTER TABLE services ADD COLUMN roster_scope_revision BIGINT NOT NULL DEFAULT 0;
CREATE TABLE service_roster_scopes (
 service_id BIGINT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
 class_id BIGINT NOT NULL REFERENCES school_classes(id) ON DELETE RESTRICT,
 PRIMARY KEY(service_id,class_id)
);
-- 트랜잭션 행 잠금으로 커밋 순서를 정한다. 시퀀스 할당 순서는 커밋 순서를 보장하지 않는다.
CREATE TABLE roster_stream_clock (
 singleton BOOLEAN PRIMARY KEY CHECK(singleton), cursor_value BIGINT NOT NULL
);
INSERT INTO roster_stream_clock VALUES(TRUE,0);
CREATE TABLE roster_changes (
 cursor_value BIGINT PRIMARY KEY,
 enrollment_id BIGINT NOT NULL, revision BIGINT NOT NULL,
 student_id BIGINT NOT NULL, academic_year INTEGER NOT NULL,
 previous_class BIGINT, class_id BIGINT, student_number INTEGER, status TEXT NOT NULL,
 recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX roster_changes_previous ON roster_changes(previous_class,cursor_value);
CREATE INDEX roster_changes_current ON roster_changes(class_id,cursor_value);
CREATE FUNCTION capture_roster_change() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE next_cursor BIGINT; previous BIGINT;
BEGIN
 IF TG_OP = 'UPDATE' THEN
   previous := OLD.class_id;
   IF (OLD.class_id,OLD.student_number,OLD.status,OLD.placement_revision) IS NOT DISTINCT FROM
      (NEW.class_id,NEW.student_number,NEW.status,NEW.placement_revision) THEN RETURN NEW; END IF;
 END IF;
 UPDATE roster_stream_clock SET cursor_value=cursor_value+1 WHERE singleton RETURNING cursor_value INTO next_cursor;
 INSERT INTO roster_changes VALUES(next_cursor,NEW.id,NEW.placement_revision,NEW.student_id,NEW.academic_year,
    previous,NEW.class_id,NEW.student_number,NEW.status,clock_timestamp());
 RETURN NEW;
END $$;
CREATE TRIGGER stream_enrollments AFTER INSERT OR UPDATE OF class_id,student_number,status,placement_revision ON enrollments
 FOR EACH ROW EXECUTE FUNCTION capture_roster_change();
CREATE TABLE roster_snapshots (
 id UUID PRIMARY KEY, service_id BIGINT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
 scope_revision BIGINT NOT NULL, watermark BIGINT NOT NULL,
 expires_at TIMESTAMPTZ NOT NULL DEFAULT (statement_timestamp()+interval '7 days')
);
CREATE INDEX roster_snapshots_owner ON roster_snapshots(service_id,expires_at);
CREATE TABLE roster_snapshot_rows (
 snapshot_id UUID NOT NULL REFERENCES roster_snapshots(id) ON DELETE CASCADE,
 enrollment_id BIGINT NOT NULL, revision BIGINT NOT NULL, student_id BIGINT NOT NULL,
 academic_year INTEGER NOT NULL, class_id BIGINT NOT NULL, student_number INTEGER, status TEXT NOT NULL,
 PRIMARY KEY(snapshot_id,enrollment_id)
);
CREATE TABLE user_delegations (
 token_hash BYTEA PRIMARY KEY CHECK(octet_length(token_hash)=32),
 session_id BIGINT NOT NULL REFERENCES user_sessions(id) ON DELETE CASCADE,
 service_id BIGINT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
 scope_revision BIGINT NOT NULL, scope TEXT NOT NULL, class_id BIGINT REFERENCES school_classes(id),
 expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX user_delegations_expiry ON user_delegations(expires_at);
