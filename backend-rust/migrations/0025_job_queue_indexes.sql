-- 수령할 종류를 먼저 고른 뒤 우선순위, ID 순서로 잠글 수 있는 첫 행까지만 읽는다.
CREATE INDEX job_claim_events ON jobs (service_id, priority DESC, id)
    WHERE status = 'PENDING' AND source_outbox_id IS NOT NULL;

-- 같은 인덱스로 대기 예약을 우선순위대로 수령하고, 서비스별 대기/실행 한도를 검사한다.
CREATE INDEX scheduled_jobs_active ON jobs (service_id, status, priority DESC, id)
    WHERE schedule_key IS NOT NULL AND status IN ('PENDING', 'RUNNING');
