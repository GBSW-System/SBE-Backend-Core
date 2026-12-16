-- 두 큐에서 각각 우선순위와 ID 순서를 지킨다. COALESCE는 선호하는 큐에서 행을
-- 잠갔으면 다른 큐를 실행하지 않아 불필요한 행 잠금과 학급 권한 검사를 피한다.
WITH next_event AS MATERIALIZED (
    SELECT j.id FROM jobs j
    WHERE j.service_id=$1 AND j.source_outbox_id IS NOT NULL AND j.status='PENDING'
      AND j.available_at<=statement_timestamp()
      AND scoped_class_event($1,j.payload,j.created_at) IS NOT NULL
    ORDER BY j.priority DESC,j.id LIMIT 1 FOR UPDATE SKIP LOCKED
), next_schedule AS MATERIALIZED (
    SELECT j.id FROM jobs j
    WHERE j.service_id=$1 AND j.source_outbox_id IS NULL AND j.schedule_key IS NOT NULL
      AND j.status='PENDING' AND j.available_at<=statement_timestamp()
    ORDER BY j.priority DESC,j.id LIMIT 1 FOR UPDATE SKIP LOCKED
), chosen AS MATERIALIZED (
    SELECT CASE WHEN $4
        THEN COALESCE((SELECT id FROM next_schedule),(SELECT id FROM next_event))
        ELSE COALESCE((SELECT id FROM next_event),(SELECT id FROM next_schedule))
    END AS id
), leased AS (
    UPDATE jobs j
    SET status='RUNNING',
        payload=CASE WHEN j.source_outbox_id IS NULL THEN j.payload ELSE scoped_class_event($1,j.payload,j.created_at) END,
        attempts=attempts+1, worker_id=$2,
        started_at=clock_timestamp(), lease_until=clock_timestamp()+timeout_seconds * interval '1 second'
    FROM chosen c WHERE j.id=c.id
    RETURNING j.*
), attempt AS (
    INSERT INTO job_attempts (job_id, attempt_number, worker_id,service_account_id)
    SELECT id, attempts, worker_id,$3 FROM leased
), turn AS (
    UPDATE service_dispatch_state SET last_was_event=(j.source_outbox_id IS NOT NULL) FROM leased j WHERE service_dispatch_state.service_id=j.service_id
)
SELECT j.id, COALESCE(e.event_type::text,j.job_type::text) AS event_type,
       CASE WHEN e.id IS NOT NULL AND j.payload->>'class_id' IS NULL THEN 2 ELSE COALESCE(e.event_version,1) END AS event_version, e.event_id::text AS event_id,
       j.payload AS payload, j.attempts, floor(extract(epoch FROM j.lease_until))::bigint AS lease_until
FROM leased j LEFT JOIN event_outbox e ON e.id=j.source_outbox_id
