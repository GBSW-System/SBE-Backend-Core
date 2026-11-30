CREATE TABLE meal_versions (
 day date NOT NULL, revision bigint NOT NULL CHECK(revision>0), menu jsonb NOT NULL, actor_id bigint NOT NULL,
 recorded_at timestamptz NOT NULL DEFAULT statement_timestamp(), PRIMARY KEY(day,revision)
);
