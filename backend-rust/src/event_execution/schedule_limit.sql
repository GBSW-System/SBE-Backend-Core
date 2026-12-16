-- 접수 중인 요청은 이미 서비스별 잠금을 보유한다. 한도에 도달했는지만 확인한다.
SELECT EXISTS (
    SELECT FROM jobs
    WHERE service_id = $1 AND schedule_key IS NOT NULL AND status IN ('PENDING', 'RUNNING')
    OFFSET 255
) OR EXISTS (
    SELECT FROM jobs
    WHERE service_id = $1 AND schedule_key IS NOT NULL
      AND created_at > statement_timestamp() - interval '1 day'
    OFFSET 1023
)
