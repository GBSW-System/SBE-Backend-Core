CREATE TABLE dorm_applications (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, user_id bigint NOT NULL, term varchar(64) NOT NULL,
 request_id uuid NOT NULL, UNIQUE(user_id,request_id), UNIQUE(user_id,term)
);
CREATE TABLE dorm_decisions (
 application_id bigint NOT NULL REFERENCES dorm_applications, revision bigint NOT NULL CHECK(revision>0),
 state text NOT NULL CHECK(state IN ('APPLIED','WITHDRAWN','APPROVED','DECLINED')), room varchar(80), actor_id bigint NOT NULL,
 recorded_at timestamptz NOT NULL DEFAULT statement_timestamp(), PRIMARY KEY(application_id,revision),
 CHECK ((state='APPROVED')=(room IS NOT NULL))
);
