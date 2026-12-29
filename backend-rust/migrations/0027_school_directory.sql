-- 같은 ID를 가진 학급·동아리·학과도 서로 다른, 변경되지 않는 그룹 ID를 갖는다.
INSERT INTO permissions(code,name,is_system) VALUES ('school.groups.teach','담당 그룹 명단 조회',true);
INSERT INTO permissions(code,name,is_system,delegation_enabled)
VALUES ('service-account.groups.self','본인 그룹 선택 조회',true,true);
INSERT INTO permissions(code,name,is_system,delegation_enabled,delegation_user_permission_id)
SELECT 'service-account.groups.teach','교사 위임 그룹 명단 조회',true,true,id
FROM permissions WHERE code='school.groups.teach';

CREATE TABLE directory_groups (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    class_id bigint UNIQUE REFERENCES school_classes,
    club_id bigint UNIQUE REFERENCES school_clubs,
    department_id bigint UNIQUE REFERENCES departments,
    custom_name varchar(100),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision>0),
    CHECK (num_nonnulls(class_id,club_id,department_id,custom_name)=1),
    CHECK (custom_name IS NULL OR btrim(custom_name)<>'')
);

CREATE FUNCTION directory_register_source() RETURNS trigger LANGUAGE plpgsql AS $directory$
BEGIN
    IF TG_TABLE_NAME='school_classes' THEN
        INSERT INTO directory_groups(class_id) VALUES(NEW.id);
    ELSIF TG_TABLE_NAME='school_clubs' THEN
        INSERT INTO directory_groups(club_id) VALUES(NEW.id);
    ELSE
        INSERT INTO directory_groups(department_id) VALUES(NEW.id);
    END IF;
    RETURN NEW;
END;
$directory$;

CREATE TRIGGER directory_register_class AFTER INSERT ON school_classes
    FOR EACH ROW EXECUTE FUNCTION directory_register_source();
CREATE TRIGGER directory_register_club AFTER INSERT ON school_clubs
    FOR EACH ROW EXECUTE FUNCTION directory_register_source();
CREATE TRIGGER directory_register_department AFTER INSERT ON departments
    FOR EACH ROW EXECUTE FUNCTION directory_register_source();
INSERT INTO directory_groups(class_id) SELECT id FROM school_classes ORDER BY id;
INSERT INTO directory_groups(club_id) SELECT id FROM school_clubs ORDER BY id;
INSERT INTO directory_groups(department_id) SELECT id FROM departments ORDER BY id;

CREATE TABLE directory_custom_members (
    group_id bigint NOT NULL REFERENCES directory_groups,
    user_id bigint NOT NULL REFERENCES users,
    PRIMARY KEY(group_id,user_id)
);
CREATE INDEX directory_custom_user ON directory_custom_members(user_id,group_id);
CREATE TABLE directory_custom_history (
    group_id bigint NOT NULL REFERENCES directory_groups,
    revision bigint NOT NULL,
    member_ids bigint[] NOT NULL,
    actor_id bigint NOT NULL REFERENCES users,
    recorded_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    PRIMARY KEY (group_id,revision)
);

-- 명시적 회수는 담임·지도교사에게도 우선한다. 학급의 서비스 승인은 기존 표에서만 관리한다.
CREATE TABLE directory_teacher_grants (
    group_id bigint NOT NULL REFERENCES directory_groups,
    teacher_id bigint NOT NULL REFERENCES teacher_profiles(user_id),
    granted boolean NOT NULL,
    expires_at timestamptz,
    PRIMARY KEY(teacher_id,group_id)
);
CREATE TABLE directory_service_grants (
    group_id bigint NOT NULL REFERENCES directory_groups,
    service_id bigint NOT NULL REFERENCES services,
    expires_at timestamptz,
    PRIMARY KEY(service_id,group_id)
);
CREATE VIEW directory_catalog AS
SELECT g.id AS group_id, COALESCE(g.class_id,g.club_id,g.department_id) AS source_id,
       CASE WHEN g.class_id IS NOT NULL THEN 'CLASS' WHEN g.club_id IS NOT NULL THEN 'CLUB'
            WHEN g.department_id IS NOT NULL THEN 'DEPARTMENT' ELSE 'CUSTOM' END AS kind,
       COALESCE(g.custom_name,b.name::text,d.name::text,c.name::text,
                concat(c.academic_year,' ',c.grade,'학년 ',c.class_number,'반')) AS name,
       COALESCE(b.revision,d.revision,c.revision,g.revision) AS revision,
       COALESCE(c.homeroom_teacher_id,b.advisor_id) AS responsible_id,
       COALESCE(b.is_active,d.is_active,
          (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date BETWEEN y.start_date AND y.end_date,
          g.custom_name IS NOT NULL) AS active
FROM directory_groups g
LEFT JOIN school_classes c ON c.id=g.class_id
LEFT JOIN academic_years y ON y.year=c.academic_year
LEFT JOIN school_clubs b ON b.id=g.club_id
LEFT JOIN departments d ON d.id=g.department_id;

-- 장기 선택 명단은 세션이나 위임 토큰을 저장하지 않는다. 매번 원 교사의 현재 권한을 평가한다.
CREATE VIEW directory_teachers AS
SELECT t.user_id FROM teacher_profiles t JOIN users u ON u.id=t.user_id
JOIN permissions p ON p.code='school.groups.teach' AND p.service_id IS NULL AND p.is_system AND p.is_active
LEFT JOIN user_permissions up ON up.user_id=t.user_id AND up.permission_id=p.id
    AND up.assigned_at<=statement_timestamp() AND (up.expires_at IS NULL OR up.expires_at>statement_timestamp())
WHERE u.status='ACTIVE' AND u.account_type='TEACHER'
  AND COALESCE(up.effect='ALLOW',EXISTS(
    SELECT FROM user_roles ur JOIN roles r ON r.id=ur.role_id AND r.is_active
    JOIN role_permissions rp ON rp.role_id=r.id AND rp.permission_id=p.id
    WHERE ur.user_id=t.user_id AND ur.assigned_at<=statement_timestamp()
      AND (ur.expires_at IS NULL OR ur.expires_at>statement_timestamp())));

CREATE FUNCTION directory_visible(teacher bigint,service bigint)
RETURNS SETOF directory_catalog LANGUAGE sql STABLE AS $visible$
    SELECT c.* FROM directory_catalog c
    LEFT JOIN directory_teacher_grants t ON t.group_id=c.group_id AND t.teacher_id=teacher
    LEFT JOIN directory_service_grants s ON s.group_id=c.group_id AND s.service_id=service
    LEFT JOIN service_roster_scopes r ON c.kind='CLASS' AND r.class_id=c.source_id AND r.service_id=service
    WHERE c.active AND EXISTS(SELECT FROM directory_teachers v WHERE v.user_id=teacher)
      AND COALESCE(t.granted AND (t.expires_at IS NULL OR t.expires_at>statement_timestamp()),c.responsible_id=teacher)
      AND CASE WHEN c.kind='CLASS' THEN r.class_id IS NOT NULL
               ELSE s.service_id IS NOT NULL AND (s.expires_at IS NULL OR s.expires_at>statement_timestamp()) END
$visible$;

-- 반 이동·정정·미래 배정에서도 오늘 효력이 있는 학급만 남긴다. 이력은 후보 탐색에만 사용한다.
CREATE INDEX directory_placement_class ON enrollment_placement_history(class_id,enrollment_id);
CREATE VIEW directory_class_members AS
SELECT c.id AS class_id,e.student_id AS user_id
FROM school_classes c
CROSS JOIN LATERAL (
    SELECT DISTINCT enrollment_id FROM enrollment_placement_history WHERE class_id=c.id
) h
-- 후보를 학급별로 먼저 줄여 모든 사용자의 이력을 평가하는 실행 계획을 막는다.
CROSS JOIN LATERAL (
    SELECT student_id FROM enrollments WHERE id=h.enrollment_id OFFSET 0
) e
JOIN LATERAL (
    SELECT p.class_id
    FROM enrollments current_term JOIN academic_years y ON y.year=current_term.academic_year
    CROSS JOIN LATERAL (
        SELECT a.class_id,a.status FROM academic_effective_placements a
        WHERE a.enrollment_id=current_term.id AND a.known_since <= (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date
        ORDER BY a.known_since DESC,a.slot DESC LIMIT 1
    ) p
    WHERE current_term.student_id=e.student_id
      AND (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date BETWEEN y.start_date AND y.end_date
      AND p.status='ENROLLED'
    ORDER BY y.start_date DESC,current_term.id DESC LIMIT 1
) active ON active.class_id=c.id;

-- 단일 사용자에서 출발할 때는 전 그룹의 명단을 생성하지 않고 소속 ID만 구한다.
CREATE VIEW directory_direct_members AS
SELECT group_id,user_id FROM directory_custom_members
UNION ALL
SELECT g.id,m.user_id FROM directory_groups g JOIN school_club_members m ON m.club_id=g.club_id
JOIN academic_years y ON y.year=m.academic_year
WHERE m.joined_at<=statement_timestamp() AND (m.left_at IS NULL OR m.left_at>statement_timestamp())
  AND (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date BETWEEN y.start_date AND y.end_date
UNION ALL
SELECT g.id,t.user_id FROM directory_groups g JOIN teacher_profiles t ON t.department_id=g.department_id;

CREATE FUNCTION directory_groups_of(subject bigint) RETURNS TABLE(group_id bigint)
LANGUAGE sql STABLE AS $groups$
    SELECT m.group_id FROM directory_direct_members m WHERE m.user_id=subject
    UNION ALL
    SELECT g.id FROM school_classes c
    JOIN directory_groups g ON g.class_id=c.id OR g.department_id=c.department_id
    WHERE c.id=sbe_notice_current_class(subject)
$groups$;

CREATE VIEW directory_memberships AS
SELECT group_id,user_id FROM directory_direct_members
UNION ALL
SELECT g.id,m.user_id FROM directory_groups g JOIN directory_class_members m ON m.class_id=g.class_id
UNION ALL
SELECT g.id,m.user_id FROM directory_groups g JOIN school_classes c ON c.department_id=g.department_id
JOIN directory_class_members m ON m.class_id=c.id;

-- group_ids는 동기화할 원본, required_group_ids는 직접 지정의 근거까지 포함한 재검증 대상이다.
CREATE TABLE directory_selections (
    id uuid PRIMARY KEY,
    service_id bigint NOT NULL REFERENCES services,
    teacher_id bigint NOT NULL REFERENCES teacher_profiles(user_id),
    mode text NOT NULL CHECK (mode IN ('SNAPSHOT','SYNC')),
    group_ids bigint[] NOT NULL,
    required_group_ids bigint[] NOT NULL CHECK (cardinality(required_group_ids)>0),
    excluded_ids bigint[] NOT NULL,
    created_at timestamptz NOT NULL DEFAULT statement_timestamp()
);
CREATE INDEX directory_selection_service ON directory_selections(service_id,teacher_id);
CREATE INDEX directory_selection_sync ON directory_selections USING gin(group_ids) WHERE mode='SYNC';
CREATE TABLE directory_fixed_members (
    selection_id uuid NOT NULL REFERENCES directory_selections ON DELETE CASCADE,
    user_id bigint NOT NULL REFERENCES users,
    PRIMARY KEY(selection_id,user_id)
);
CREATE INDEX directory_fixed_user ON directory_fixed_members(user_id,selection_id);
