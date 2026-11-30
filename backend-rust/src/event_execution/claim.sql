WITH candidate AS (
    SELECT id FROM jobs
    WHERE service_id=$1 AND (source_outbox_id IS NOT NULL OR schedule_key IS NOT NULL)
      AND status='PENDING' AND available_at <= statement_timestamp()
    ORDER BY priority DESC, available_at, id
    LIMIT 1 FOR UPDATE SKIP LOCKED
), leased AS (
    UPDATE jobs j
    SET status='RUNNING', attempts=attempts+1, worker_id=$2,
        started_at=clock_timestamp(), lease_until=clock_timestamp()+timeout_seconds * interval '1 second'
    FROM candidate c WHERE j.id=c.id
    RETURNING j.*
), attempt AS (
    INSERT INTO job_attempts (job_id, attempt_number, worker_id)
    SELECT id, attempts, worker_id FROM leased
)
SELECT j.id, COALESCE(e.event_type::text,j.job_type::text) AS event_type,
       COALESCE(e.event_version,1) AS event_version, e.event_id::text AS event_id,
       j.payload, j.attempts, floor(extract(epoch FROM j.lease_until))::bigint AS lease_until
FROM leased j LEFT JOIN event_outbox e ON e.id=j.source_outbox_id
