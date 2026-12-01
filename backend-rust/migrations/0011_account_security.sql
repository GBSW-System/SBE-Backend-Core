ALTER TABLE password_reset_requests ADD COLUMN dismissed_at timestamptz;
ALTER TABLE account_tickets ADD COLUMN ticket_id uuid NOT NULL DEFAULT gen_random_uuid();
ALTER TABLE user_private_profiles ADD COLUMN pending_school_email varchar(254) COLLATE school_text;

-- 과거에는 이메일 소유 확인을 기록하지 않았다. 주소를 보존하고 재확인을 대기한다.
UPDATE user_private_profiles SET pending_school_email=school_email,school_email=NULL,revision=revision+1 WHERE school_email IS NOT NULL;

-- 세션에는 JSON 정수로 정확히 표현 가능한 무작위 공개 ID를 발급한다.
ALTER TABLE user_sessions ADD COLUMN public_id bigint NOT NULL DEFAULT
    (4503599627370496 + (('x'||substr(replace(gen_random_uuid()::text,'-',''),1,13))::bit(52)::bigint)),
    ADD UNIQUE(user_id,public_id);
-- 이력 커서는 사용자마다 따로 증가한다. 기존 행의 상대 순서는 보존한다.
CREATE TABLE user_history_counters (
    user_id bigint PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    last_sequence bigint NOT NULL
);
ALTER TABLE user_history ADD COLUMN user_sequence bigint;
WITH ranked AS (SELECT id,row_number() OVER (PARTITION BY user_id ORDER BY id) AS n FROM user_history)
UPDATE user_history h SET user_sequence=r.n FROM ranked r WHERE h.id=r.id;
INSERT INTO user_history_counters(user_id,last_sequence)
SELECT user_id,max(user_sequence) FROM user_history GROUP BY user_id;
ALTER TABLE user_history ALTER COLUMN user_sequence SET NOT NULL, ADD UNIQUE(user_id,user_sequence);
CREATE FUNCTION assign_user_history_sequence() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO user_history_counters(user_id,last_sequence) VALUES(NEW.user_id,1)
    ON CONFLICT(user_id) DO UPDATE SET last_sequence=user_history_counters.last_sequence+1
    RETURNING last_sequence INTO NEW.user_sequence;
    RETURN NEW;
END $$;
CREATE TRIGGER assign_history_sequence BEFORE INSERT ON user_history FOR EACH ROW EXECUTE FUNCTION assign_user_history_sequence();

CREATE TABLE account_login_failures (
    user_id bigint NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    source_hash bytea NOT NULL CHECK(octet_length(source_hash)=32),
    attempts integer NOT NULL,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY(user_id,source_hash)
);
CREATE INDEX idx_account_login_failures_expiry ON account_login_failures(expires_at);
CREATE TABLE password_change_attempts (
    user_id bigint PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    attempts integer NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE INDEX idx_password_change_attempts_expiry ON password_change_attempts(expires_at);
CREATE INDEX idx_account_ticket_expiry ON account_tickets(expires_at);
CREATE INDEX idx_password_reset_age ON password_reset_requests(requested_at);
CREATE INDEX idx_user_session_revocation ON user_sessions(revoked_at) WHERE revoked_at IS NOT NULL;
