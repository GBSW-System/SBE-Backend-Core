INSERT INTO permissions (code, name, is_system)
VALUES ('service-account.chat.send', '서브 백엔드의 채팅 메시지 전송', true);

-- 이전 버전의 임시 요청에는 서비스 계정을 증명할 수 있는 정보가 없다.
-- 확정된 메시지는 보존하고 처리 중이던 임시 요청만 무효화한다.
DELETE FROM chat_ai_pending;

ALTER TABLE chat_ai_pending
    ADD COLUMN service_account_id bigint NOT NULL REFERENCES service_accounts(id) ON DELETE CASCADE,
    ADD COLUMN credential_revision bigint NOT NULL CHECK (credential_revision > 0),
    ADD COLUMN lifecycle_revision bigint NOT NULL CHECK (lifecycle_revision >= 0);

CREATE INDEX chat_ai_pending_service_account ON chat_ai_pending (service_account_id);
