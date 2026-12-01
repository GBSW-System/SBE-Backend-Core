CREATE TABLE admin_read_audit (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, actor_id bigint NOT NULL,
    request_id uuid NOT NULL, viewed_ids bigint[] NOT NULL, occurred_at timestamptz NOT NULL DEFAULT statement_timestamp()
);

-- 채점 순서는 제출마다 한 번 고정한다. 기존 대기 답안도 학생별 FIFO 순번으로 이관한다.
ALTER TABLE oj_submissions ADD COLUMN judge_round bigint NOT NULL DEFAULT 0 CHECK(judge_round>=0);
WITH pending AS (
 SELECT s.id,row_number() OVER (PARTITION BY s.user_id ORDER BY s.id) AS turn
 FROM oj_submissions s
 WHERE NOT EXISTS (SELECT FROM oj_results r WHERE r.submission_id=s.id AND r.revision>1)
)
UPDATE oj_submissions s SET judge_round=p.turn FROM pending p WHERE s.id=p.id;
CREATE INDEX oj_queue_order ON oj_submissions(judge_round,id);
CREATE INDEX oj_user_queue_order ON oj_submissions(user_id,judge_round DESC);

CREATE TABLE oj_queue_progress (
 singleton boolean PRIMARY KEY CHECK(singleton), last_shown_round bigint NOT NULL,
 legacy_max_id bigint NOT NULL
);
INSERT INTO oj_queue_progress SELECT true,0,coalesce(max(id),0) FROM oj_submissions;

CREATE FUNCTION assign_judge_round() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE shown bigint;
BEGIN
 SELECT last_shown_round INTO shown FROM oj_queue_progress WHERE singleton FOR UPDATE;
 SELECT greatest(shown+1,coalesce(max(s.judge_round),0)+1) INTO NEW.judge_round
 FROM oj_submissions s WHERE s.user_id=NEW.user_id
 AND NOT EXISTS (SELECT FROM oj_results r WHERE r.submission_id=s.id AND r.revision>1);
 RETURN NEW;
END $$;
CREATE TRIGGER assign_submission_turn BEFORE INSERT ON oj_submissions FOR EACH ROW EXECUTE FUNCTION assign_judge_round();

-- 예전 숫자 커서는 제출 ID였다. 새 숫자는 그 범위 위에서 발급해 기존 페이지도 재개할 수 있다.
CREATE TABLE oj_judge_cursors (
 token bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
 submission_id bigint NOT NULL REFERENCES oj_submissions(id) ON DELETE CASCADE,
 legacy_after_id bigint NOT NULL,
 UNIQUE(submission_id,legacy_after_id)
);
SELECT setval(pg_get_serial_sequence('oj_judge_cursors','token'), greatest(legacy_max_id,1),legacy_max_id>0)
FROM oj_queue_progress;
