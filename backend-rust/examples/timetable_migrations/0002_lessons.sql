CREATE TABLE timetable_lesson_versions (
 class_id bigint NOT NULL CHECK (class_id>0), lesson_date date NOT NULL, period smallint NOT NULL CHECK(period BETWEEN 1 AND 20),
 revision bigint NOT NULL CHECK(revision>0), subject varchar(120), room varchar(80), actor_id bigint NOT NULL,
 recorded_at timestamptz NOT NULL DEFAULT statement_timestamp(), PRIMARY KEY(class_id,lesson_date,period,revision)
);
