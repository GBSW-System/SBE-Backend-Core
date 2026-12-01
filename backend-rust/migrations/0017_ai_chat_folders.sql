CREATE TABLE chat_ai_folders (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    owner_id bigint NOT NULL REFERENCES users(id),
    title text NOT NULL CHECK (char_length(btrim(title)) BETWEEN 1 AND 100),
    is_default boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    UNIQUE (id, owner_id)
);

CREATE UNIQUE INDEX chat_ai_folders_default_owner ON chat_ai_folders (owner_id) WHERE is_default;
CREATE INDEX chat_ai_folders_owner_cursor ON chat_ai_folders (owner_id, id);

ALTER TABLE chat_rooms ADD COLUMN ai_folder_id bigint;

-- 기존 AI 방과 메시지 식별자를 보존하고 소유자별 기본 폴더를 연결한다.
INSERT INTO chat_ai_folders (owner_id, title, is_default, created_at)
SELECT owner_id, '기본 폴더', true, min(created_at)
FROM chat_rooms WHERE kind = 'AI' GROUP BY owner_id ORDER BY owner_id;

UPDATE chat_rooms AS room SET ai_folder_id = folder.id
FROM chat_ai_folders AS folder
WHERE room.kind = 'AI' AND folder.owner_id = room.owner_id AND folder.is_default;

ALTER TABLE chat_rooms
    ADD CONSTRAINT chat_rooms_ai_folder_kind CHECK ((kind = 'AI') = (ai_folder_id IS NOT NULL)),
    ADD CONSTRAINT chat_rooms_ai_folder_owner FOREIGN KEY (ai_folder_id, owner_id)
        REFERENCES chat_ai_folders (id, owner_id);

CREATE INDEX chat_rooms_ai_folder_cursor ON chat_rooms (ai_folder_id, id) WHERE kind = 'AI';
