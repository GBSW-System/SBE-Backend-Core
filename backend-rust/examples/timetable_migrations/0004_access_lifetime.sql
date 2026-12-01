-- 코어 접속이 끊기면 짧은 재확인 기한이 지난 저장 명단은 조회되지 않는다.
ALTER TABLE timetable_roster_checkpoint ADD COLUMN verified_until timestamptz;
CREATE OR REPLACE VIEW timetable_roster_live AS
SELECT r.* FROM timetable_roster_rows r CROSS JOIN timetable_roster_checkpoint c
WHERE c.published AND c.snapshot_expires_at > statement_timestamp()
  AND c.verified_until > statement_timestamp() AND r.student_id IS NOT NULL;
ALTER TABLE timetable_placements ALTER COLUMN class_id DROP NOT NULL;
-- 이전 소비자는 해제 이벤트를 받지 못했다. 다음 코어 스냅샷 또는 새 이벤트에서 다시 확인한다.
ALTER TABLE timetable_placements ADD COLUMN needs_reconciliation boolean NOT NULL DEFAULT false;
UPDATE timetable_placements SET class_id=NULL, needs_reconciliation=true;
