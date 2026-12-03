INSERT INTO permissions (code, name, is_system) VALUES
    ('service-account.notifications.send', '서비스 알림 보내기', true),
    ('core.announcements.manage', '공지 및 확인 이력 관리', true);

CREATE TABLE notification_types (
    service_id bigint NOT NULL REFERENCES services(id),
    type_code text COLLATE "C" NOT NULL CHECK (type_code ~ '^[a-z][a-z0-9._-]{0,63}$'),
    label text NOT NULL CHECK (char_length(label) BETWEEN 1 AND 120),
    recipients text NOT NULL CHECK (recipients IN ('ACTIVE_USERS', 'SCOPED_STUDENTS')),
    is_active boolean NOT NULL,
    revision bigint NOT NULL CHECK (revision >= 1),
    PRIMARY KEY (service_id, type_code)
);

CREATE TABLE notifications (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    service_id bigint NOT NULL,
    type_code text COLLATE "C" NOT NULL,
    recipient_user_id bigint NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    resource_id text COLLATE "C" NOT NULL CHECK (resource_id ~ '^[A-Za-z0-9][A-Za-z0-9._:-]{0,95}$'),
    idempotency_key text COLLATE "C" NOT NULL CHECK (idempotency_key ~ '^[A-Za-z0-9][A-Za-z0-9._:-]{0,95}$'),
    label text NOT NULL CHECK (char_length(label) BETWEEN 1 AND 120),
    policy_revision bigint NOT NULL CHECK (policy_revision >= 1),
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    read_at timestamptz,
    FOREIGN KEY (service_id, type_code) REFERENCES notification_types(service_id, type_code),
    UNIQUE (service_id, idempotency_key)
);
CREATE INDEX notifications_recipient_cursor ON notifications (recipient_user_id, id DESC);
CREATE INDEX notifications_recipient_unread ON notifications (recipient_user_id, id DESC) WHERE read_at IS NULL;

-- 한 서비스의 하루 발송량을 제한한다. 날짜가 바뀌면 같은 행을 재사용한다.
CREATE TABLE notification_send_usage (
    service_id bigint PRIMARY KEY REFERENCES services(id) ON DELETE CASCADE,
    use_day date NOT NULL,
    send_count integer NOT NULL CHECK (send_count BETWEEN 1 AND 1000)
);

CREATE TABLE announcements (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision >= 1)
);

-- 공개 상태나 대상의 변경도 명세 본문과 함께 독립된 리비전으로 보존한다.
CREATE TABLE announcement_revisions (
    announcement_id bigint NOT NULL REFERENCES announcements(id) ON DELETE CASCADE,
    revision bigint NOT NULL CHECK (revision >= 1),
    actor_user_id bigint REFERENCES users(id) ON DELETE SET NULL,
    title text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 120),
    body text NOT NULL CHECK (char_length(body) BETWEEN 1 AND 8000),
    audience text NOT NULL CHECK (audience IN ('SCHOOL', 'CLASS', 'CLUB')),
    class_id bigint REFERENCES school_classes(id),
    club_id bigint REFERENCES school_clubs(id),
    published boolean NOT NULL,
    requires_acknowledgment boolean NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    CHECK ((audience = 'CLASS') = (class_id IS NOT NULL)),
    CHECK ((audience = 'CLUB') = (club_id IS NOT NULL)),
    PRIMARY KEY (announcement_id, revision)
);

CREATE TABLE announcement_acknowledgments (
    announcement_id bigint NOT NULL,
    revision bigint NOT NULL,
    user_id bigint NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    acknowledged_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    PRIMARY KEY (announcement_id, revision, user_id),
    FOREIGN KEY (announcement_id, revision) REFERENCES announcement_revisions(announcement_id, revision) ON DELETE CASCADE
);

-- 오늘 효력이 있는 학적 이력으로만 학급을 판단한다.
CREATE FUNCTION sbe_notice_current_class(subject_id bigint) RETURNS bigint
LANGUAGE sql STABLE AS $notice_class$
    SELECT placement.class_id
    FROM enrollments e JOIN academic_years y ON y.year = e.academic_year
    CROSS JOIN LATERAL (
        SELECT p.class_id, p.status FROM academic_effective_placements p
        WHERE p.enrollment_id=e.id AND p.known_since <= (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date
        ORDER BY p.known_since DESC, p.slot DESC LIMIT 1
    ) placement
    WHERE e.student_id=subject_id AND (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date BETWEEN y.start_date AND y.end_date
      AND placement.status='ENROLLED'
    ORDER BY y.start_date DESC, e.id DESC LIMIT 1
$notice_class$;

CREATE FUNCTION sbe_notice_audience_visible(audience text, class_id bigint, club_id bigint, actor bigint)
RETURNS boolean LANGUAGE sql STABLE AS $notice_visible$
    SELECT CASE audience
        WHEN 'SCHOOL' THEN true
        WHEN 'CLASS' THEN COALESCE(sbe_notice_current_class(actor)=class_id, false) OR EXISTS (
            SELECT 1 FROM school_classes c JOIN academic_years y ON y.year=c.academic_year
            WHERE c.id=class_id AND c.homeroom_teacher_id=actor
              AND (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date BETWEEN y.start_date AND y.end_date)
        WHEN 'CLUB' THEN EXISTS (
            SELECT 1 FROM school_clubs c WHERE c.id=club_id AND c.is_active AND (
                c.advisor_id=actor OR EXISTS (
                    SELECT 1 FROM school_club_members m JOIN academic_years y ON y.year=m.academic_year
                    WHERE m.club_id=c.id AND m.user_id=actor AND m.joined_at<=statement_timestamp()
                      AND (m.left_at IS NULL OR m.left_at>statement_timestamp())
                      AND (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date BETWEEN y.start_date AND y.end_date)))
        ELSE false
    END
$notice_visible$;
