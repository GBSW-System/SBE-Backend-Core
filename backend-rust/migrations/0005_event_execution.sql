-- 구독을 해지한 뒤 재등록해도 과거 학생 변경을 소급 전달하지 않는다.
CREATE TABLE event_subscriptions (
    service_id BIGINT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
    event_type VARCHAR(128) COLLATE "C" NOT NULL,
    subscribed_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (service_id, event_type)
);

-- 같은 이벤트를 여러 코어 인스턴스가 처리해도 서비스별 전달 작업은 한 건이다.
ALTER TABLE jobs
    ADD COLUMN source_outbox_id BIGINT REFERENCES event_outbox(id),
    ADD COLUMN schedule_key VARCHAR(128) COLLATE "C",
    ADD COLUMN scheduled_for TIMESTAMPTZ,
    ADD CONSTRAINT uq_job_delivery UNIQUE (service_id, source_outbox_id),
    ADD CONSTRAINT uq_scheduled_job UNIQUE (service_id, schedule_key);

CREATE INDEX idx_service_jobs_ready ON jobs (service_id, available_at, id)
    WHERE status = 'PENDING' AND (source_outbox_id IS NOT NULL OR schedule_key IS NOT NULL);
