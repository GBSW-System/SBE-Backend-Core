CREATE TABLE chat_rooms (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind text NOT NULL CHECK (kind IN ('DIRECT', 'GLOBAL', 'GROUP', 'AI')),
    title text NOT NULL CHECK (char_length(title) <= 100),
    owner_id bigint REFERENCES users(id),
    direct_low_id bigint REFERENCES users(id),
    direct_high_id bigint REFERENCES users(id),
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    UNIQUE (id, kind),
    CHECK (
        (kind = 'DIRECT' AND owner_id IS NULL AND direct_low_id IS NOT NULL AND direct_high_id IS NOT NULL
            AND direct_low_id < direct_high_id AND title = '')
        OR (kind = 'GLOBAL' AND owner_id IS NULL AND direct_low_id IS NULL AND direct_high_id IS NULL)
        OR (kind IN ('GROUP', 'AI') AND owner_id IS NOT NULL AND direct_low_id IS NULL AND direct_high_id IS NULL
            AND char_length(btrim(title)) > 0)
    )
);

CREATE UNIQUE INDEX chat_rooms_single_global ON chat_rooms (kind) WHERE kind = 'GLOBAL';
CREATE UNIQUE INDEX chat_rooms_direct_pair ON chat_rooms (direct_low_id, direct_high_id) WHERE kind = 'DIRECT';
CREATE INDEX chat_rooms_direct_low ON chat_rooms (direct_low_id, id) WHERE kind = 'DIRECT';
CREATE INDEX chat_rooms_direct_high ON chat_rooms (direct_high_id, id) WHERE kind = 'DIRECT';
CREATE INDEX chat_rooms_owner ON chat_rooms (owner_id, id) WHERE owner_id IS NOT NULL;

INSERT INTO chat_rooms (kind, title) VALUES ('GLOBAL', '전체 채팅');

-- 그룹 소유자는 chat_rooms에 따로 기록하고, 나머지 99명만 슬롯에 넣는다.
CREATE TABLE chat_group_members (
    room_id bigint NOT NULL,
    room_kind text NOT NULL DEFAULT 'GROUP' CHECK (room_kind = 'GROUP'),
    user_id bigint NOT NULL REFERENCES users(id),
    slot smallint NOT NULL CHECK (slot BETWEEN 2 AND 100),
    PRIMARY KEY (room_id, user_id),
    UNIQUE (room_id, slot),
    FOREIGN KEY (room_id, room_kind) REFERENCES chat_rooms (id, kind) ON DELETE CASCADE
);

CREATE INDEX chat_group_members_user ON chat_group_members (user_id, room_id);

CREATE TABLE chat_messages (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    room_id bigint NOT NULL,
    room_kind text NOT NULL,
    sender_user_id bigint REFERENCES users(id),
    author text NOT NULL,
    content text NOT NULL CHECK (char_length(content) BETWEEN 1 AND 4000),
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    FOREIGN KEY (room_id, room_kind) REFERENCES chat_rooms (id, kind) ON DELETE CASCADE,
    CHECK ((author = 'USER' AND sender_user_id IS NOT NULL)
        OR (author = 'ASSISTANT' AND sender_user_id IS NULL AND room_kind = 'AI'))
);

CREATE INDEX chat_messages_room_cursor ON chat_messages (room_id, id);

-- 제공자 호출 중에는 방이나 사용자 행의 잠금을 유지하지 않는다.
CREATE TABLE chat_ai_pending (
    room_id bigint PRIMARY KEY,
    room_kind text NOT NULL DEFAULT 'AI' CHECK (room_kind = 'AI'),
    token uuid NOT NULL,
    prompt text NOT NULL CHECK (char_length(prompt) BETWEEN 1 AND 4000),
    expires_at timestamptz NOT NULL,
    FOREIGN KEY (room_id, room_kind) REFERENCES chat_rooms (id, kind) ON DELETE CASCADE
);

CREATE INDEX chat_ai_pending_expiration ON chat_ai_pending (expires_at);

-- UTC 날짜가 바뀌면 같은 행을 초기화해서 사용자당 한 행만 유지한다.
CREATE TABLE chat_ai_usage (
    user_id bigint PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    usage_day date NOT NULL,
    attempts smallint NOT NULL CHECK (attempts BETWEEN 1 AND 20)
);

CREATE TABLE chat_ai_budget (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    usage_day date NOT NULL,
    attempts smallint NOT NULL CHECK (attempts BETWEEN 1 AND 500)
);

INSERT INTO permissions (code, name, is_system) VALUES ('core.chat.ai.use', 'AI 채팅 사용', true);
