-- 기존에 명시적으로 가져온 식별자를 새 학과/동아리 생성 시 다시 사용하지 않는다.
LOCK TABLE departments,school_clubs IN SHARE ROW EXCLUSIVE MODE;
DO $$
DECLARE rel regclass; seq regclass; high bigint;
BEGIN
    FOREACH rel IN ARRAY ARRAY['departments','school_clubs']::regclass[] LOOP
        seq := pg_get_serial_sequence(rel::text,'id')::regclass;
        EXECUTE format('SELECT max(id) FROM %s',rel) INTO high;
        IF high >= COALESCE(pg_sequence_last_value(seq),1) THEN
            PERFORM setval(seq,high,true);
        END IF;
    END LOOP;
END $$;

ALTER TABLE academic_years ADD COLUMN revision bigint NOT NULL DEFAULT 1;
ALTER TABLE semesters ADD COLUMN revision bigint NOT NULL DEFAULT 1;
ALTER TABLE school_classes ADD COLUMN revision bigint NOT NULL DEFAULT 1;
ALTER TABLE departments ADD COLUMN revision bigint NOT NULL DEFAULT 1;
ALTER TABLE school_clubs ADD COLUMN revision bigint NOT NULL DEFAULT 1;

CREATE TABLE academic_catalog_history (
    catalog text NOT NULL,
    resource_id bigint NOT NULL,
    revision bigint NOT NULL,
    value jsonb NOT NULL,
    actor_id bigint REFERENCES users(id),
    recorded_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    PRIMARY KEY(catalog,resource_id,revision)
);

ALTER TABLE enrollment_placement_history
    ADD COLUMN corrects_revision bigint,
    ADD COLUMN correction_reason varchar(500),
    ADD FOREIGN KEY (enrollment_id,corrects_revision)
        REFERENCES enrollment_placement_history(enrollment_id,revision),
    ADD CHECK (corrects_revision IS NULL OR corrects_revision < revision),
    ADD CHECK ((corrects_revision IS NULL) = (correction_reason IS NULL));

-- 원본의 논리 순서는 유지하고, 효력 조회에는 해당 원본의 마지막 정정만 사용한다.
CREATE VIEW academic_effective_placements AS
SELECT DISTINCT ON (enrollment_id, COALESCE(corrects_revision,revision))
    enrollment_id, revision, COALESCE(corrects_revision,revision) AS slot,
    class_id, student_number, status, effective_date, recorded_at,
    COALESCE(effective_date,(recorded_at AT TIME ZONE 'Asia/Seoul')::date) AS known_since
FROM enrollment_placement_history
ORDER BY enrollment_id, COALESCE(corrects_revision,revision), revision DESC;

CREATE TABLE club_application_history (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    club_id bigint NOT NULL REFERENCES school_clubs,
    academic_year integer NOT NULL REFERENCES academic_years,
    user_id bigint NOT NULL REFERENCES users,
    action text NOT NULL CHECK (action IN ('APPLY','APPROVE','LEAVE','REJECT','RECORDED_JOIN','RECORDED_LEAVE')),
    actor_id bigint REFERENCES users,
    CHECK (actor_id IS NOT NULL OR action IN ('RECORDED_JOIN','RECORDED_LEAVE')),
    recorded_at timestamptz NOT NULL DEFAULT statement_timestamp()
);
-- 이전 자료에는 실제 가입/탈퇴일만 있다. 승인자나 승인 시각은 추정하지 않는다.
INSERT INTO club_application_history(club_id,academic_year,user_id,action,recorded_at)
SELECT club_id,academic_year,user_id,'RECORDED_JOIN',joined_at FROM school_club_members;
INSERT INTO club_application_history(club_id,academic_year,user_id,action,recorded_at)
SELECT club_id,academic_year,user_id,'RECORDED_LEAVE',left_at FROM school_club_members WHERE left_at IS NOT NULL;
CREATE INDEX club_applicant_history ON club_application_history(club_id,academic_year,user_id,id DESC);

CREATE TABLE academic_batch_previews (
    id uuid PRIMARY KEY,
    actor_id bigint NOT NULL REFERENCES users,
    entries jsonb NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT statement_timestamp() + interval '15 minutes',
    result jsonb
);

CREATE INDEX expired_academic_batches ON academic_batch_previews(expires_at) WHERE result IS NULL;

CREATE VIEW academic_catalog AS
SELECT 'YEARS'::text AS catalog,year::bigint AS id,year,NULL::bigint AS parent_id,
    start_date,end_date,jsonb_build_object('year',year,'startDate',start_date,'endDate',end_date,
        'status',status,'revision',revision) AS value FROM academic_years
UNION ALL SELECT 'SEMESTERS',id,academic_year,NULL,start_date,end_date,
    jsonb_build_object('id',id,'year',academic_year,'number',semester_number,'startDate',start_date,
        'endDate',end_date,'status',status,'revision',revision) FROM semesters
UNION ALL SELECT 'CLASSES',id,academic_year,department_id,NULL,NULL,
    jsonb_build_object('id',id,'year',academic_year,'grade',grade,'number',class_number,'name',name,
        'departmentId',department_id,'homeroomTeacherId',homeroom_teacher_id,'revision',revision) FROM school_classes
UNION ALL SELECT 'DEPARTMENTS',id,NULL,NULL,NULL,NULL,
    jsonb_build_object('id',id,'code',code,'name',name,'type',department_type,'description',description,
        'active',is_active,'revision',revision) FROM departments
UNION ALL SELECT 'CLUBS',id,NULL,NULL,NULL,NULL,
    jsonb_build_object('id',id,'code',code,'name',name,'advisorId',advisor_id,'description',description,
        'active',is_active,'revision',revision) FROM school_clubs;

INSERT INTO academic_catalog_history(catalog,resource_id,revision,value)
SELECT catalog,id,1,value FROM academic_catalog;

CREATE FUNCTION record_academic_catalog() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE resource bigint;
BEGIN
    resource := (to_jsonb(NEW)->>TG_ARGV[1])::bigint;
    INSERT INTO academic_catalog_history(catalog,resource_id,revision,value,actor_id)
    SELECT catalog,id,NEW.revision,value,NULLIF(current_setting('sbe.academic_actor',true),'')::bigint
    FROM academic_catalog WHERE catalog=TG_ARGV[0] AND id=resource;
    RETURN NULL;
END $$;
CREATE FUNCTION increment_academic_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.revision := OLD.revision + 1;
    RETURN NEW;
END $$;
DO $$
DECLARE target text[];
BEGIN
    FOREACH target SLICE 1 IN ARRAY ARRAY[
        ['academic_years','YEARS','year'],['semesters','SEMESTERS','id'],
        ['school_classes','CLASSES','id'],['departments','DEPARTMENTS','id'],['school_clubs','CLUBS','id']
    ] LOOP
        EXECUTE format('CREATE TRIGGER catalog_revision BEFORE UPDATE ON %I FOR EACH ROW EXECUTE FUNCTION increment_academic_revision()',target[1]);
        EXECUTE format('CREATE TRIGGER catalog_history AFTER INSERT OR UPDATE ON %I FOR EACH ROW EXECUTE FUNCTION record_academic_catalog(%L,%L)',target[1],target[2],target[3]);
    END LOOP;
END $$;
