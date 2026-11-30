CREATE TABLE oj_problems (
 code varchar(64) NOT NULL, revision bigint NOT NULL CHECK(revision>0), title varchar(160) NOT NULL, active boolean NOT NULL,
 actor_id bigint NOT NULL, recorded_at timestamptz NOT NULL DEFAULT statement_timestamp(), PRIMARY KEY (code,revision)
);
CREATE TABLE oj_submissions (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, user_id bigint NOT NULL, request_id uuid NOT NULL,
 problem_code varchar(64) NOT NULL, problem_revision bigint NOT NULL, language varchar(32) NOT NULL, source_code text NOT NULL,
 created_at timestamptz NOT NULL DEFAULT statement_timestamp(), UNIQUE(user_id,request_id),
 FOREIGN KEY(problem_code,problem_revision) REFERENCES oj_problems(code,revision)
);
CREATE TABLE oj_results (
 submission_id bigint NOT NULL REFERENCES oj_submissions, revision bigint NOT NULL CHECK(revision>0),
 verdict text NOT NULL CHECK(verdict IN ('QUEUED','ACCEPTED','WRONG_ANSWER','TIME_LIMIT','RUNTIME_ERROR','COMPILE_ERROR')),
 score integer CHECK(score BETWEEN 0 AND 100), actor_id bigint NOT NULL, recorded_at timestamptz NOT NULL DEFAULT statement_timestamp(),
 PRIMARY KEY(submission_id,revision)
);
