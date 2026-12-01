//! 학사 등록에서 전학·휴학까지의 변경 순서와 이력·아웃박스가 같은 트랜잭션에서 유지되는지 확인한다.

use super::*;
use serde_json::json;
use sqlx::PgPool;
use tonic::Code;

/// 지정한 Bearer 세션을 메타데이터에 붙여 실제 핸들러가 읽는 형태의 gRPC 요청을 만든다.
fn request<T>(body: T, bearer: &str) -> Request<T> {
    let mut request = Request::new(body);
    request
        .metadata_mut()
        .insert("authorization", format!("Bearer {bearer}").parse().unwrap());
    request
}

const MANAGER: &str = "fixture-academic-manager";
/// 학사 관리 권한과 로그인 세션을 준비하고 같은 테스트 DB를 사용하는 학사 핸들러를 반환한다.
async fn manager(pool: &PgPool) -> anyhow::Result<Academics> {
    sqlx::raw_sql("INSERT INTO users (id,name,account_type,status) VALUES(9000,'담당자','OFFICIAL','ACTIVE');
        INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(9000,sha256('fixture-academic-manager'::bytea),now()+interval '1 hour');
        INSERT INTO user_permissions(user_id,permission_id) SELECT 9000,id FROM permissions WHERE code='core.academics.manage';")
        .execute(pool).await?;
    Ok(Academics::new(Database::from_pool(pool.clone())))
}
/// 사용자 유형과 프로필 번호를 지정해 학생이나 교사를 만들고 배정에 쓸 ID를 얻는다.
async fn create_user(api: &Academics, kind: &str, number: &str) -> anyhow::Result<i64> {
    Ok(api
        .create_user(request(
            CreateUserRequest {
                name: "학사 테스트".into(),
                account_type: kind.into(),
                profile_number: number.into(),
            },
            MANAGER,
        ))
        .await?
        .into_inner()
        .id)
}
/// 학생·학급·기대 리비전·효력일로 학급 배정 요청을 만든다.
fn set(student_id: i64, class_id: i64, expected: i64, day: &str) -> Request<SetPlacementRequest> {
    request(
        SetPlacementRequest {
            student_id,
            year: 2024,
            class_id,
            expected_revision: Some(expected),
            effective_date: day.into(),
            student_number: Some(7),
        },
        MANAGER,
    )
}
/// 학년도와 학생 및 두 학급을 준비해 학급 이동 전후를 비교할 식별자를 반환한다.
async fn school(api: &Academics) -> anyhow::Result<(i64, i64, i64)> {
    let student = create_user(api, "STUDENT", "fixture-student").await?;
    let teacher = create_user(api, "TEACHER", "fixture-teacher").await?;
    api.create_year(request(
        CreateYearRequest {
            year: 2024,
            start_date: "2024-03-01".into(),
            end_date: "2025-02-28".into(),
        },
        MANAGER,
    ))
    .await?;
    let create = |number| {
        api.create_class(request(
            CreateClassRequest {
                year: 2024,
                grade: 1,
                number,
                name: None,
                homeroom_teacher_id: Some(teacher),
            },
            MANAGER,
        ))
    };
    let a = create(1).await?.into_inner().id;
    let b = create(2).await?.into_inner().id;
    Ok((student, a, b))
}

/// 학생을 다른 반으로 이동했을 때 배정 이력이 리비전 순서로 쌓이고 이벤트에 필요한 정보만 남는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn student_moves_append_ordered_history_and_minimal_events(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = manager(&pool).await?;
    let (student, a, b) = school(&api).await?;
    let first = api
        .set_placement(set(student, a, 0, "2024-03-01"))
        .await?
        .into_inner();
    let second = api
        .set_placement(set(student, b, 1, "2024-03-05"))
        .await?
        .into_inner();
    assert_eq!(
        (first.enrollment_id, 1, 2),
        (second.enrollment_id, first.revision, second.revision)
    );
    assert_eq!(
        api.set_placement(set(student, a, 1, "2024-03-06"))
            .await
            .unwrap_err()
            .code(),
        Code::Aborted
    );
    assert_eq!(
        api.set_placement(set(student, a, 2, "2024-03-03"))
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
    sqlx::query("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES($1,sha256('fixture-student-session'::bytea),now()+interval '1 day')")
        .bind(student).execute(&pool).await?;
    let input = ListPlacementsRequest {
        student_id: student,
        year: 2024,
        before_revision: None,
    };
    let page = api
        .list_placements(request(input.clone(), "fixture-student-session"))
        .await?
        .into_inner();
    assert_eq!(
        page.placements
            .iter()
            .map(|p| p.class_id)
            .collect::<Vec<_>>(),
        [Some(b), Some(a)]
    );
    assert_eq!(
        page.placements[0].effective_date.as_deref(),
        Some("2024-03-05")
    );
    assert!(!page.placements[0].recorded_at.is_empty());
    let their = ListPlacementsRequest {
        student_id: 9000,
        ..input.clone()
    };
    assert_eq!(
        api.list_placements(request(their, "fixture-student-session"))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    let their_profile = ProfileRequest { user_id: 9000 };
    assert_eq!(
        api.get_profile(request(their_profile, "fixture-student-session"))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    let mine = api
        .get_profile(request(
            ProfileRequest { user_id: student },
            "fixture-student-session",
        ))
        .await?
        .into_inner();
    assert_eq!(mine.profile_number.as_deref(), Some("fixture-student"));
    let events:Vec<serde_json::Value>=sqlx::query_scalar("SELECT payload FROM event_outbox WHERE event_type='academic.student.class_changed' ORDER BY id")
        .fetch_all(&pool).await?;
    assert_eq!(
        events,
        vec![
            json!({"student_id":student,"academic_year":2024,"previous_class_id":null,"class_id":a,"revision":1}),
            json!({"student_id":student,"academic_year":2024,"previous_class_id":a,"class_id":b,"revision":2})
        ]
    );
    let mut same = set(student, b, 2, "2024-03-05");
    same.get_mut().student_number = Some(3);
    assert_eq!(api.set_placement(same).await?.into_inner().revision, 3);
    let events: i64 = sqlx::query_scalar("SELECT count(*) FROM event_outbox")
        .fetch_one(&pool)
        .await?;
    assert_eq!(events, 2, "번호만 변경하면 반 이동 이벤트가 생기지 않는다");
    Ok(())
}

/// 학기 기간이 겹치거나 학급 참조가 잘못된 등록 요청이 거부되는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn overlapping_semesters_and_invalid_class_references_fail(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = manager(&pool).await?;
    let (student, a, _) = school(&api).await?;
    let semester = |number, start: &str, end: &str| {
        request(
            CreateSemesterRequest {
                year: 2024,
                number,
                start_date: start.into(),
                end_date: end.into(),
            },
            MANAGER,
        )
    };
    api.create_semester(semester(1, "2024-03-01", "2024-07-31"))
        .await?;
    assert_eq!(
        api.create_semester(semester(2, "2024-07-31", "2024-12-20"))
            .await
            .unwrap_err()
            .code(),
        Code::AlreadyExists
    );
    assert_eq!(
        api.create_semester(semester(2, "2024-08-01", "2025-03-01"))
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    assert_eq!(
        api.create_class(request(
            CreateClassRequest {
                year: 2024,
                grade: 2,
                number: 8,
                name: None,
                homeroom_teacher_id: Some(student)
            },
            MANAGER
        ))
        .await
        .unwrap_err()
        .code(),
        Code::FailedPrecondition
    );
    let mut r = set(student, a, 0, "2024-03-01");
    r.get_mut().year = 2023;
    assert_eq!(
        api.set_placement(r).await.unwrap_err().code(),
        Code::NotFound
    );
    assert_eq!(
        api.set_placement(set(student, a, 0, "2024-02-28"))
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    Ok(())
}

/// 경쟁하는 최초 배정이 중복 생성되지 않고 아웃박스 기록 실패 시 학적도 롤백되는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn concurrent_first_placement_and_outbox_rollback(pool: PgPool) -> anyhow::Result<()> {
    let api = manager(&pool).await?;
    let (student, a, b) = school(&api).await?;
    let (x, y) = tokio::join!(
        api.set_placement(set(student, a, 0, "2024-04-01")),
        api.set_placement(set(student, a, 0, "2024-04-01"))
    );
    let failure = match (x, y) {
        (Ok(_), Err(e)) | (Err(e), Ok(_)) => e,
        other => panic!("잘못된 동시 배정 결과 {other:?}"),
    };
    assert_eq!(failure.code(), Code::Aborted);
    sqlx::query("ALTER TABLE event_outbox ADD CONSTRAINT fail_placement_event CHECK (event_type<>'academic.student.class_changed') NOT VALID")
        .execute(&pool).await?;
    assert_eq!(
        api.set_placement(set(student, b, 1, "2024-04-02"))
            .await
            .unwrap_err()
            .code(),
        Code::Internal
    );
    let current:(i64,i64,i64,i64)=sqlx::query_as("SELECT class_id,placement_revision,(SELECT count(*) FROM enrollment_placement_history),(SELECT count(*) FROM event_outbox) FROM enrollments")
        .fetch_one(&pool).await?;
    assert_eq!(current, (a, 1, 1, 1));
    Ok(())
}

/// 효력일을 알 수 없는 기존 배정이 마이그레이션 후에도 그 날짜를 비워 둔 채 이력으로 보존되는지 확인한다.
#[sqlx::test(migrations = false)]
async fn migration_keeps_legacy_placement_with_unknown_effective_date(
    pool: PgPool,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(include_str!("../../migrations/0001_initial.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql("INSERT INTO users(id,name,account_type) VALUES(1,'기존 학생','STUDENT');
        INSERT INTO student_profiles(user_id,student_id) VALUES(1,'기존학번');
        INSERT INTO academic_years(year,start_date,end_date) VALUES(2024,'2024-03-01','2025-02-28');
        INSERT INTO school_classes(id,academic_year,grade,class_number) VALUES(9,2024,1,1);
        INSERT INTO enrollments(student_id,academic_year,class_id,student_number) VALUES(1,2024,9,2);")
        .execute(&mut *tx).await?;
    sqlx::raw_sql(include_str!("../../migrations/0004_academics.sql"))
        .execute(&mut *tx)
        .await?;
    let snapshot:(i64,i64,i32,Option<Date>,Option<i64>)=sqlx::query_as("SELECT revision,class_id,student_number,effective_date,actor_user_id FROM enrollment_placement_history")
        .fetch_one(&mut *tx).await?;
    assert_eq!(snapshot, (1, 9, 2, None, None));
    let next: i64 = sqlx::query_scalar(
        "INSERT INTO users (name,account_type) VALUES('새 학생','STUDENT') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(next, 2);
    tx.commit().await?;
    Ok(())
}

/// 휴학·복학 등 상태 변경과 학급 이동이 같은 재학 리비전을 공유해 오래된 요청이 적용되지 않는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn enrollment_status_and_transfer_share_one_revision_chain(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = manager(&pool).await?;
    let (student, a, b) = school(&api).await?;
    api.set_placement(set(student, a, 0, "2024-03-01")).await?;
    let change = |status: &str, revision, day: &str| {
        request(
            SetEnrollmentStatusRequest {
                student_id: student,
                year: 2024,
                status: status.into(),
                expected_revision: Some(revision),
                effective_date: day.into(),
            },
            MANAGER,
        )
    };
    api.set_enrollment_status(change("LEAVE_OF_ABSENCE", 1, "2024-05-01"))
        .await?;
    assert_eq!(
        api.set_placement(set(student, b, 2, "2024-06-01"))
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
    api.set_enrollment_status(change("ENROLLED", 2, "2024-06-02"))
        .await?;
    let (left, right) = tokio::join!(
        api.set_enrollment_status(change("GRADUATED", 3, "2024-11-30")),
        api.set_enrollment_status(change("COMPLETED", 3, "2024-11-30"))
    );
    assert!(matches!((&left,&right),(Ok(_),Err(e))|(Err(e),Ok(_)) if e.code()==Code::Aborted));
    let (terminal,ended,class,number,revision):(String,Date,i64,Option<i32>,i64)=sqlx::query_as(
        "SELECT status::text,(ended_at AT TIME ZONE 'Asia/Seoul')::date,class_id,student_number,placement_revision FROM enrollments")
        .fetch_one(&pool).await?;
    assert!(terminal == "GRADUATED" || terminal == "COMPLETED");
    assert_eq!(
        (ended, class, number, revision),
        (date("2024-11-30")?, a, None, 4)
    );
    assert_eq!(
        api.set_enrollment_status(change("ENROLLED", 4, "2024-12-01"))
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
    let history = api
        .list_placements(request(
            ListPlacementsRequest {
                student_id: student,
                year: 2024,
                before_revision: Some(4),
            },
            MANAGER,
        ))
        .await?
        .into_inner();
    assert_eq!(
        history
            .placements
            .iter()
            .map(|r| r.status.as_str())
            .collect::<Vec<_>>(),
        vec!["ENROLLED", "LEAVE_OF_ABSENCE", "ENROLLED"]
    );
    // 배정·휴학·복학·종료의 네 전이는 각 리비전에 맞는 갱신 또는 해제 이벤트를 남긴다.
    let events:Vec<(i32,i64,Option<i64>)>=sqlx::query_as("SELECT event_version,(payload->>'revision')::bigint,(payload->>'class_id')::bigint FROM event_outbox ORDER BY id")
        .fetch_all(&pool).await?;
    assert_eq!(
        events,
        [(1, 1, Some(a)), (2, 2, None), (1, 3, Some(a)), (2, 4, None)]
    );
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn stopped_students_can_leave_but_cannot_be_reassigned(pool: PgPool) -> anyhow::Result<()> {
    let api = manager(&pool).await?;
    let (student, a, b) = school(&api).await?;
    api.set_placement(set(student, a, 0, "2024-03-01")).await?;
    sqlx::query("UPDATE users SET status='STOPPED' WHERE id=$1")
        .bind(student)
        .execute(&pool)
        .await?;
    assert_eq!(
        api.set_placement(set(student, b, 1, "2024-04-01"))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    api.set_enrollment_status(request(
        SetEnrollmentStatusRequest {
            student_id: student,
            year: 2024,
            status: "TRANSFERRED".into(),
            expected_revision: Some(1),
            effective_date: "2024-04-01".into(),
        },
        MANAGER,
    ))
    .await?;
    let (version, payload): (i32, serde_json::Value) =
        sqlx::query_as("SELECT event_version,payload FROM event_outbox ORDER BY id DESC LIMIT 1")
            .fetch_one(&pool)
            .await?;
    assert_eq!(version, 2);
    assert_eq!(payload["previous_class_id"], a);
    assert!(payload["class_id"].is_null());
    Ok(())
}
