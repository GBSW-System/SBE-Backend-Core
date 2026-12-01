CREATE FUNCTION dorm_term_key(value text) RETURNS text LANGUAGE sql IMMUTABLE STRICT
AS $$ SELECT lower(btrim(regexp_replace(value,'[[:space:]]+', ' ', 'g'))) $$;
CREATE TABLE dorm_terms (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name varchar(64) NOT NULL,
    term_key text GENERATED ALWAYS AS (dorm_term_key(name)) STORED UNIQUE,
    accepting boolean NOT NULL DEFAULT false
);
INSERT INTO dorm_terms(name) SELECT min(term) FROM dorm_applications GROUP BY dorm_term_key(term);
ALTER TABLE dorm_applications ADD COLUMN term_id bigint REFERENCES dorm_terms;
UPDATE dorm_applications a SET term_id=t.id FROM dorm_terms t WHERE dorm_term_key(a.term)=t.term_key;
ALTER TABLE dorm_applications ALTER COLUMN term_id SET NOT NULL;
-- 기존에 중복된 신청은 모두 보존하고, 최초 신청이 해당 학기의 신규 접수를 막는다.
CREATE TABLE dorm_term_claims (
    user_id bigint NOT NULL, term_id bigint NOT NULL REFERENCES dorm_terms,
    application_id bigint NOT NULL REFERENCES dorm_applications, PRIMARY KEY(user_id,term_id)
);
INSERT INTO dorm_term_claims SELECT user_id,term_id,min(id) FROM dorm_applications GROUP BY user_id,term_id;
CREATE FUNCTION claim_dorm_term() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO dorm_term_claims VALUES (NEW.user_id,NEW.term_id,NEW.id);
    RETURN NEW;
END $$;
CREATE TRIGGER dorm_claim AFTER INSERT ON dorm_applications FOR EACH ROW EXECUTE FUNCTION claim_dorm_term();
CREATE TABLE admin_read_audit (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, actor_id bigint NOT NULL,
    request_id uuid NOT NULL, viewed_ids bigint[] NOT NULL, occurred_at timestamptz NOT NULL DEFAULT statement_timestamp()
);
