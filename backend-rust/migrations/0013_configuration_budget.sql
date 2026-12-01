-- 리비전 경계와 원문을 분리해 같은 서비스의 동일 JSON 본문을 한 번만 보관한다.
CREATE TABLE service_configuration_documents (
    service_id bigint NOT NULL REFERENCES services(id) ON DELETE RESTRICT,
    digest bytea NOT NULL, document jsonb NOT NULL, PRIMARY KEY(service_id,digest)
);
ALTER TABLE service_configuration_versions RENAME TO service_configuration_entries;
ALTER TABLE service_configuration_entries ADD COLUMN document_digest bytea,
    ADD FOREIGN KEY(service_id,document_digest) REFERENCES service_configuration_documents(service_id,digest);
INSERT INTO service_configuration_documents
    SELECT DISTINCT service_id,sha256(convert_to(configuration::text,'UTF8')),configuration
    FROM service_configuration_entries WHERE configuration IS NOT NULL;
UPDATE service_configuration_entries SET document_digest=sha256(convert_to(configuration::text,'UTF8'))
    WHERE configuration IS NOT NULL;
ALTER TABLE service_configuration_entries DROP COLUMN configuration;

CREATE TABLE service_configuration_budgets (
    service_id bigint PRIMARY KEY REFERENCES services(id) ON DELETE CASCADE,
    used_bytes bigint NOT NULL CHECK(used_bytes>=0)
);
INSERT INTO service_configuration_budgets
SELECT e.service_id,128*count(*) + coalesce((SELECT sum(octet_length(d.document::text))
    FROM service_configuration_documents d WHERE d.service_id=e.service_id),0)
FROM service_configuration_entries e GROUP BY e.service_id;

CREATE VIEW service_configuration_versions AS
SELECT e.service_id,e.revision,d.document AS configuration,e.changed_by,e.changed_at,e.restored_from_revision
FROM service_configuration_entries e LEFT JOIN service_configuration_documents d
    ON (e.service_id,e.document_digest)=(d.service_id,d.digest);
CREATE FUNCTION append_configuration_version() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    body_bytes bigint := coalesce(octet_length(NEW.configuration::text),0);
    additional bigint := 128;
    body_digest bytea := sha256(convert_to(NEW.configuration::text,'UTF8'));
BEGIN
    IF body_digest IS NOT NULL THEN
        INSERT INTO service_configuration_documents VALUES(NEW.service_id,body_digest,NEW.configuration)
            ON CONFLICT DO NOTHING;
        IF FOUND THEN
            additional := additional + body_bytes;
            IF body_bytes>65536 THEN
                RAISE EXCEPTION 'configuration too large' USING ERRCODE='23514', CONSTRAINT='configuration_history_quota';
            END IF;
        ELSIF NOT EXISTS (SELECT FROM service_configuration_documents
                 WHERE service_id=NEW.service_id AND digest=body_digest AND document=NEW.configuration) THEN
            RAISE EXCEPTION 'document identity conflict';
        END IF;
    END IF;
    INSERT INTO service_configuration_budgets AS b(service_id,used_bytes) VALUES(NEW.service_id,additional)
        ON CONFLICT(service_id) DO UPDATE SET used_bytes=b.used_bytes+excluded.used_bytes
        WHERE b.used_bytes+excluded.used_bytes<=16777216;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'configuration history budget exhausted' USING ERRCODE='23514', CONSTRAINT='configuration_history_quota';
    END IF;
    NEW.changed_at := coalesce(NEW.changed_at,statement_timestamp());
    INSERT INTO service_configuration_entries(service_id,revision,document_digest,changed_by,changed_at,restored_from_revision)
        VALUES(NEW.service_id,NEW.revision,body_digest,NEW.changed_by,NEW.changed_at,NEW.restored_from_revision);
    RETURN NEW;
END $$;
CREATE TRIGGER configuration_history_budget INSTEAD OF INSERT ON service_configuration_versions
    FOR EACH ROW EXECUTE FUNCTION append_configuration_version();
