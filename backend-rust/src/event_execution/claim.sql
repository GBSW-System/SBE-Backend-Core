WITH candidate AS (
    SELECT j.id, CASE WHEN j.source_outbox_id IS NULL THEN j.payload ELSE scoped_class_event($1,j.payload,j.created_at) END AS body FROM jobs j
    WHERE service_id=$1 AND (source_outbox_id IS NOT NULL OR schedule_key IS NOT NULL)
      AND status='PENDING' AND available_at <= statement_timestamp()
      AND (source_outbox_id IS NULL OR scoped_class_event($1,j.payload,j.created_at) IS NOT NULL)
    ORDER BY ((source_outbox_id IS NOT NULL) <> $4) DESC, priority DESC, id
    LIMIT 1 FOR UPDATE SKIP LOCKED
), leased AS (
    UPDATE jobs j
    SET status='RUNNING', payload=c.body, attempts=attempts+1, worker_id=$2,
        started_at=clock_timestamp(), lease_until=clock_timestamp()+timeout_seconds * interval '1 second'
    FROM candidate c WHERE j.id=c.id
    RETURNING j.*, c.body
), attempt AS (
    INSERT INTO job_attempts (job_id, attempt_number, worker_id,service_account_id)
    SELECT id, attempts, worker_id,$3 FROM leased
), turn AS (
    UPDATE service_dispatch_state SET last_was_event=(j.source_outbox_id IS NOT NULL) FROM leased j WHERE service_dispatch_state.service_id=j.service_id
)
SELECT j.id, COALESCE(e.event_type::text,j.job_type::text) AS event_type,
       CASE WHEN e.id IS NOT NULL AND j.body->>'class_id' IS NULL THEN 2 ELSE COALESCE(e.event_version,1) END AS event_version, e.event_id::text AS event_id,
       j.body AS payload, j.attempts, floor(extract(epoch FROM j.lease_until))::bigint AS lease_until
FROM leased j LEFT JOIN event_outbox e ON e.id=j.source_outbox_id
