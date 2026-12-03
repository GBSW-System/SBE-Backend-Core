CREATE TABLE api_doc_sources (
    source_code VARCHAR(64) COLLATE "C" PRIMARY KEY CHECK (source_code ~ '^[a-z][a-z0-9_-]{0,63}$'),
    last_fetch_at TIMESTAMPTZ,
    last_fetch_result SMALLINT CHECK (last_fetch_result BETWEEN 1 AND 6),
    latest_revision BIGINT NOT NULL DEFAULT 0 CHECK (latest_revision >= 0),
    CHECK ((last_fetch_at IS NULL) = (last_fetch_result IS NULL))
);

CREATE TABLE api_doc_revisions (
    source_code VARCHAR(64) COLLATE "C" NOT NULL REFERENCES api_doc_sources(source_code) ON DELETE CASCADE,
    revision BIGINT NOT NULL CHECK (revision > 0),
    document_hash BYTEA NOT NULL CHECK (octet_length(document_hash) = 32),
    document_json BYTEA NOT NULL CHECK (octet_length(document_json) BETWEEN 1 AND 2097152),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (source_code, revision)
);

-- 포트 임대가 만료되어 삭제된 뒤에도 마지막 정상 보고 시각을 표시한다.
CREATE TABLE api_doc_port_reports (
    service_id BIGINT PRIMARY KEY REFERENCES services(id) ON DELETE CASCADE,
    reported_at TIMESTAMPTZ NOT NULL
);

INSERT INTO api_doc_port_reports (service_id, reported_at)
SELECT service_id, MAX(expires_at) - interval '90 seconds'
FROM service_port_leases GROUP BY service_id;

CREATE FUNCTION api_doc_record_port_report() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO api_doc_port_reports(service_id, reported_at)
  VALUES (NEW.service_id, clock_timestamp())
  ON CONFLICT (service_id) DO UPDATE
  SET reported_at = GREATEST(api_doc_port_reports.reported_at, EXCLUDED.reported_at);
  RETURN NEW;
END;
$$;

CREATE TRIGGER api_doc_port_report
AFTER INSERT OR UPDATE OF expires_at ON service_port_leases
FOR EACH ROW EXECUTE FUNCTION api_doc_record_port_report();
