INSERT INTO permissions(code,name,is_system) VALUES
    ('core.accounts.manage','계정 발급 및 관리',true),
    ('core.private.manage','비공개 프로필 열람 및 변경',true);

ALTER TABLE roles ADD COLUMN revision bigint NOT NULL DEFAULT 0 CHECK(revision >= 0);
ALTER TABLE permissions ADD COLUMN revision bigint NOT NULL DEFAULT 0 CHECK(revision >= 0);
ALTER TABLE user_preferences ADD COLUMN revision bigint NOT NULL DEFAULT 0 CHECK(revision >= 0);
ALTER TABLE user_private_profiles ADD COLUMN revision bigint NOT NULL DEFAULT 0 CHECK(revision >= 0);

-- 관리자가 신원을 확인하고 전달한 일회용 토큰만 자격 증명을 변경할 수 있다.
CREATE TABLE account_tickets (
    user_id bigint PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    purpose text NOT NULL CHECK(purpose IN ('INVITE','RESET')),
    login_id varchar(100) COLLATE school_text NOT NULL,
    token_hash bytea NOT NULL UNIQUE CHECK(octet_length(token_hash)=32),
    expires_at timestamptz NOT NULL,
    issued_by bigint REFERENCES users(id) ON DELETE SET NULL
);
CREATE TABLE password_reset_requests (
    user_id bigint PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    requested_at timestamptz NOT NULL DEFAULT statement_timestamp()
);
