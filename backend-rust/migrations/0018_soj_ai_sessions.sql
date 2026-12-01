ALTER TABLE chat_ai_folders
    ADD COLUMN is_soj boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT chat_ai_folders_soj_not_default CHECK (NOT (is_default AND is_soj));

CREATE UNIQUE INDEX chat_ai_folders_soj_owner ON chat_ai_folders (owner_id) WHERE is_soj;

ALTER TABLE chat_rooms
    ADD COLUMN soj_problem_id bigint,
    ADD CONSTRAINT chat_rooms_soj_problem_kind CHECK (
        soj_problem_id IS NULL OR (kind = 'AI' AND soj_problem_id > 0)
    );

CREATE UNIQUE INDEX chat_rooms_soj_problem_owner
    ON chat_rooms (owner_id, soj_problem_id) WHERE soj_problem_id IS NOT NULL;
