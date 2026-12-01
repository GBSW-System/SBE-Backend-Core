CREATE TABLE chat_ai_collection_views (
    service_code varchar(64) PRIMARY KEY,
    folder_id bigint NOT NULL UNIQUE CHECK (folder_id <= 0),
    title text NOT NULL,
    external_id_alias text NOT NULL CHECK (
        external_id_alias ~ '^[a-z][A-Za-z0-9]{0,60}Id$'
        AND external_id_alias NOT IN ('ownerId', 'aiFolderId')
    )
);

-- Preserve the public folder and JSON field used by deployments of migration 18.
INSERT INTO chat_ai_collection_views (service_code, folder_id, title, external_id_alias)
SELECT code, 0, 'SOJ 문제', 'sojProblemId' FROM services WHERE code = 'soj';

ALTER TABLE chat_ai_folders
    ADD COLUMN service_id bigint REFERENCES services(id),
    ADD CONSTRAINT chat_ai_folders_service_not_default CHECK (NOT (is_default AND service_id IS NOT NULL));

UPDATE chat_ai_folders SET service_id = (SELECT id FROM services WHERE code = 'soj')
WHERE is_soj;

-- Stop the upgrade if a legacy folder has lost its service association.
DO $$
BEGIN
    IF EXISTS (SELECT FROM chat_ai_folders WHERE is_soj AND service_id IS NULL) THEN
        RAISE EXCEPTION 'A legacy AI collection is missing its registered service';
    END IF;
END
$$;

ALTER TABLE chat_ai_folders DROP COLUMN is_soj;

CREATE UNIQUE INDEX chat_ai_folders_service_owner ON chat_ai_folders(owner_id, service_id)
    WHERE service_id IS NOT NULL;

ALTER TABLE chat_rooms RENAME COLUMN soj_problem_id TO external_id;
ALTER TABLE chat_rooms RENAME CONSTRAINT chat_rooms_soj_problem_kind TO chat_rooms_external_id_kind;
DROP INDEX chat_rooms_soj_problem_owner;

CREATE UNIQUE INDEX chat_rooms_folder_external_id ON chat_rooms(ai_folder_id, external_id)
    WHERE external_id IS NOT NULL;

CREATE VIEW chat_room_details AS
SELECT r.id, r.kind, r.title, r.owner_id, r.created_at,
       COALESCE(v.folder_id, r.ai_folder_id) AS ai_folder_id,
       r.external_id, v.external_id_alias
FROM chat_rooms r
LEFT JOIN chat_ai_folders f ON f.id = r.ai_folder_id
LEFT JOIN services s ON s.id = f.service_id
LEFT JOIN chat_ai_collection_views v ON v.service_code = s.code;
