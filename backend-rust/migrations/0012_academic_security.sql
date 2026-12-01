-- 구형 전역 커서를 폐기한다. 각 소비자는 새 범위와 새 커서로 동기화한다.
DELETE FROM roster_snapshots;
ALTER TABLE roster_snapshots ALTER COLUMN expires_at SET DEFAULT LEAST(
    statement_timestamp()+interval '5 minutes',
    (((statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date + 1)::timestamp AT TIME ZONE 'Asia/Seoul'));
CREATE INDEX delegation_session_expiry ON user_delegations(session_id,expires_at);
UPDATE jobs SET available_at=created_at WHERE schedule_key IS NOT NULL AND status='PENDING' AND available_at<created_at;
CREATE INDEX scheduled_job_quota ON jobs(service_id,created_at) WHERE schedule_key IS NOT NULL;

-- 재승인은 이전 승인 기간의 미수령 이벤트를 다시 열지 않는다.
ALTER TABLE service_roster_scopes ADD COLUMN granted_at timestamptz NOT NULL DEFAULT '-infinity';
ALTER TABLE service_roster_scopes ALTER COLUMN granted_at SET DEFAULT clock_timestamp();

-- 수신자가 승인받은 양 끝점만 전달한다. 양쪽 모두 범위를 벗어나면 배달 대상에서 제외한다.
CREATE FUNCTION scoped_class_event(owner_id bigint, body jsonb, as_of timestamptz) RETURNS jsonb
LANGUAGE sql STABLE AS $$
 WITH endpoints AS (
   SELECT (SELECT class_id FROM service_roster_scopes WHERE service_id=owner_id AND granted_at<=as_of AND class_id=(body->>'previous_class_id')::bigint) AS previous,
          (SELECT class_id FROM service_roster_scopes WHERE service_id=owner_id AND granted_at<=as_of AND class_id=(body->>'class_id')::bigint) AS current_class
 )
 SELECT jsonb_build_object('student_id',body->'student_id','academic_year',body->'academic_year',
  'revision',body->'revision','previous_class_id',previous,'class_id',current_class)
 FROM endpoints WHERE previous IS NOT NULL OR current_class IS NOT NULL;
$$;
CREATE OR REPLACE FUNCTION capture_roster_change() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE next_cursor BIGINT; previous BIGINT;
BEGIN
 IF TG_OP = 'UPDATE' THEN
   IF OLD.status='ENROLLED' THEN previous := OLD.class_id; END IF;
   IF (OLD.class_id,OLD.student_number,OLD.status,OLD.placement_revision) IS NOT DISTINCT FROM
      (NEW.class_id,NEW.student_number,NEW.status,NEW.placement_revision) THEN RETURN NEW; END IF;
 END IF;
 UPDATE roster_stream_clock SET cursor_value=cursor_value+1 WHERE singleton RETURNING cursor_value INTO next_cursor;
 INSERT INTO roster_changes VALUES(next_cursor,NEW.id,NEW.placement_revision,NEW.student_id,NEW.academic_year,
    previous,NEW.class_id,NEW.student_number,NEW.status,clock_timestamp());
 RETURN NEW;
END $$;

-- 한 서비스의 실행 가능한 작업 두 종류에 번갈아 수령 기회를 준다.
CREATE TABLE service_dispatch_state (
 service_id bigint PRIMARY KEY REFERENCES services ON DELETE CASCADE,
 last_was_event boolean NOT NULL DEFAULT false
);
ALTER TABLE job_attempts ADD COLUMN service_account_id bigint REFERENCES service_accounts ON DELETE SET NULL;

-- 공개 커서의 소유 스냅샷과 원래 내부 위치를 함께 검사한다.
CREATE TABLE roster_change_cursors(
 snapshot_id uuid NOT NULL REFERENCES roster_snapshots(id) ON DELETE CASCADE,
 position bigint NOT NULL CHECK(position>1),
 watermark bigint NOT NULL,
 PRIMARY KEY(snapshot_id,position)
);
-- 현재 가입 요청 상태와 외부에 표시할 리비전은 동아리·학년도·학생 단위로 관리한다.
CREATE TABLE club_application_state(
 club_id bigint NOT NULL REFERENCES school_clubs, academic_year integer NOT NULL REFERENCES academic_years,
 user_id bigint NOT NULL REFERENCES users, revision bigint NOT NULL, action text NOT NULL, recorded_at timestamptz NOT NULL,
 PRIMARY KEY(club_id,academic_year,user_id)
);
ALTER TABLE club_application_history ADD COLUMN local_revision bigint;
WITH ranked AS (SELECT id,row_number() OVER (PARTITION BY club_id,academic_year,user_id ORDER BY id) AS revision FROM club_application_history)
UPDATE club_application_history h SET local_revision=r.revision FROM ranked r WHERE h.id=r.id;
ALTER TABLE club_application_history ALTER COLUMN local_revision SET NOT NULL;
CREATE UNIQUE INDEX club_scoped_revision ON club_application_history(club_id,academic_year,user_id,local_revision);
INSERT INTO club_application_state SELECT DISTINCT ON(club_id,academic_year,user_id)
 club_id,academic_year,user_id,local_revision,action,recorded_at FROM club_application_history ORDER BY club_id,academic_year,user_id,local_revision DESC;
CREATE FUNCTION record_club_application_state() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 INSERT INTO club_application_state AS s(club_id,academic_year,user_id,revision,action,recorded_at)
 VALUES(NEW.club_id,NEW.academic_year,NEW.user_id,1,NEW.action,NEW.recorded_at)
 ON CONFLICT(club_id,academic_year,user_id) DO UPDATE SET revision=s.revision+1,action=EXCLUDED.action,recorded_at=EXCLUDED.recorded_at
 RETURNING revision INTO NEW.local_revision;
 RETURN NEW;
END $$;
CREATE TRIGGER update_club_application_state BEFORE INSERT ON club_application_history FOR EACH ROW EXECUTE FUNCTION record_club_application_state();

-- 학년도 날짜를 정정하면 같은 날에도 예전 기준으로 만든 명단을 다시 발급한다.
CREATE FUNCTION invalidate_year_rosters() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM cursor_value FROM roster_stream_clock WHERE singleton FOR UPDATE;
 DELETE FROM roster_snapshots h WHERE EXISTS(
   SELECT FROM service_roster_scopes s JOIN school_classes c ON c.id=s.class_id
   WHERE s.service_id=h.service_id AND c.academic_year=NEW.year);
 RETURN NEW;
END $$;
CREATE TRIGGER invalidate_changed_academic_year AFTER UPDATE OF start_date,end_date ON academic_years
 FOR EACH ROW WHEN ((OLD.start_date,OLD.end_date) IS DISTINCT FROM (NEW.start_date,NEW.end_date))
 EXECUTE FUNCTION invalidate_year_rosters();
