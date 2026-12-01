//! 과거 명단 접근 범위, 입학 미리보기·재실행, 동아리 승인과 기존 자료의 마이그레이션을 DB에서 검증한다.

use super::*;
use crate::{academics::placements::place, rpc::academics::SetPlacementRequest};
use sqlx::PgPool;
use tonic::Code;
/// 날짜별 명단과 동아리 권한을 비교할 학생·교사·학년도·학급을 테스트 DB에 준비한다.
async fn school(pool: &PgPool) -> anyhow::Result<()> {
    sqlx::raw_sql("INSERT INTO users(id,name,account_type,status) VALUES
        (7001,'교사','TEACHER','ACTIVE'),(7002,'학생','STUDENT','ACTIVE'),(7003,'다른 학생','STUDENT','ACTIVE');
        INSERT INTO teacher_profiles(user_id,employee_number) VALUES(7001,'teacher');
        INSERT INTO student_profiles(user_id,student_id) VALUES(7002,'student1'),(7003,'student2');
        INSERT INTO academic_years(year,start_date,end_date) VALUES(2024,'2024-03-01','2025-02-28'),(2025,'2025-03-01','2026-02-28');
        INSERT INTO school_classes(id,academic_year,grade,class_number,homeroom_teacher_id) VALUES(101,2024,1,1,7001),(102,2024,1,2,NULL),(201,2025,2,1,7001);")
        .execute(pool).await?;
    Ok(())
}
/// 지정한 효력일과 기대 리비전으로 테스트 학생의 학급 배정 요청을 만든다.
fn move_to(class_id: i64, revision: i64, date: &str) -> SetPlacementRequest {
    SetPlacementRequest {
        student_id: 7002,
        year: 2024,
        class_id,
        expected_revision: Some(revision),
        student_number: Some(7),
        effective_date: date.into(),
    }
}
/// 날짜와 학급을 지정해 당시 재학 중인 학생을 조회할 명단 요청을 만든다.
fn roster(class: i64, date: &str) -> DirectoryRosterRequest {
    DirectoryRosterRequest {
        class_id: class,
        date: Some(date.into()),
        after_student_id: 0,
    }
}
/// 학급 이동 전후의 명단과 정정 이력이 기준일에 맞고, 권한 없는 사용자가 다른 학급을 열람할 수 없는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn historical_roster_and_correction_are_scoped(pool: PgPool) -> anyhow::Result<()> {
    school(&pool).await?;
    let mut tx = pool.begin().await?;
    let first = place(&mut tx, 7001, move_to(101, 0, "2024-03-01")).await?;
    place(&mut tx, 7001, move_to(102, 1, "2024-04-01")).await?;
    sqlx::query("UPDATE users SET name='새 이름' WHERE id=7002")
        .execute(&mut *tx)
        .await?;
    assert!(placement::roster(&mut tx,(7001,false),roster(101,"2024-03-31")).await?["items"][0]["name"].is_null());
    assert_eq!(
        placement::roster(&mut tx, (7001, false), roster(101, "2024-03-31")).await?["items"][0]["studentId"],
        7002
    );
    assert_eq!(
        placement::roster(&mut tx, (7001, false), roster(101, "2024-04-01")).await?["items"],
        json!([])
    );
    assert_eq!(
        placement::roster(&mut tx, (7003, false), roster(101, "2024-03-31"))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        placement::get(
            &mut tx,
            (7003, false),
            DirectoryPlacementRequest {
                student_id: Some(7002),
                date: None
            }
        )
        .await
        .unwrap_err()
        .code(),
        Code::PermissionDenied
    );
    let correction = json!({"targetRevision":1,"expectedRevision":2,"reason":"전입일 정정","effectiveDate":"2024-03-04","studentNumber":3});
    placement::correct(
        &mut tx,
        7001,
        first.enrollment_id,
        serde_json::from_value(correction.clone())?,
    )
    .await?;
    assert_eq!(
        placement::roster(&mut tx, (7001, false), roster(101, "2024-03-02")).await?["items"],
        json!([])
    );
    assert_eq!(
        placement::roster(&mut tx, (7001, false), roster(101, "2024-03-05")).await?["items"][0]["studentNumber"],
        3
    );
    assert_eq!(
        placement::get(
            &mut tx,
            (7002, false),
            DirectoryPlacementRequest {
                student_id: None,
                date: Some("2024-04-01".into())
            }
        )
        .await?["classId"],
        102
    );
    assert_eq!(
        placement::correct(
            &mut tx,
            7001,
            first.enrollment_id,
            serde_json::from_value(correction)?
        )
        .await
        .unwrap_err()
        .code(),
        Code::Aborted
    );
    assert_eq!(
        place(&mut tx, 7001, move_to(101, 3, "2024-03-29"))
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
    let latest = json!({"targetRevision":2,"expectedRevision":3,"reason":"배정 자료 정정","effectiveDate":"2024-04-01","classId":101});
    placement::correct(
        &mut tx,
        7001,
        first.enrollment_id,
        serde_json::from_value(latest)?,
    )
    .await?;
    let last:Value=sqlx::query_scalar("SELECT payload FROM event_outbox WHERE event_type='academic.student.class_changed' ORDER BY id DESC LIMIT 1")
        .fetch_one(&mut *tx).await?;
    assert_eq!(
        (last["revision"].as_i64(), last["class_id"].as_i64()),
        (Some(4), Some(101))
    );
    placement::correct(&mut tx,7001,first.enrollment_id,serde_json::from_value(json!({"targetRevision":2,"expectedRevision":4,"reason":"학급 배정 해제","effectiveDate":"2024-04-01","classId":null,"studentNumber":null}))?).await?;
    let (version, body): (i32, Value) =
        sqlx::query_as("SELECT event_version,payload FROM event_outbox ORDER BY id DESC LIMIT 1")
            .fetch_one(&mut *tx)
            .await?;
    assert_eq!(version, 2);
    assert_eq!(body["previous_class_id"], 101);
    assert!(body["class_id"].is_null());
    tx.commit().await?;
    Ok(())
}
/// 입학 미리보기에서 재사용할 신입생 이름·학번·학급의 JSON 요청을 만든다.
fn intake() -> Value {
    json!({"kind":"INTAKE","year":2024,"entries":[
        {"name":"신입","profileNumber":"intake-4","classId":101,"studentNumber":5,"expectedRevision":0,"effectiveDate":"2024-03-01"},
        {"studentId":7003,"classId":102,"studentNumber":6,"expectedRevision":0,"effectiveDate":"2024-03-01"}]})
}
/// 미리보기에서 학생이 등록되지 않고, 기준 변경 뒤의 적용은 거부되며, 성공한 배치의 재요청은 같은 결과를 반환하는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn batch_preview_and_stale_apply_roll_back_then_replay(pool: PgPool) -> anyhow::Result<()> {
    school(&pool).await?;
    let mut tx = pool.begin().await?;
    let preview = batches::preview(&mut tx, 7001, serde_json::from_value(intake())?).await?;
    let id: uuid::Uuid = preview["batchId"].as_str().unwrap().parse()?;
    tx.commit().await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM enrollments")
            .fetch_one(&pool)
            .await?,
        0
    );
    sqlx::query("UPDATE school_classes SET name='변경' WHERE id=102")
        .execute(&pool)
        .await?;
    let mut tx = pool.begin().await?;
    assert_eq!(
        batches::apply(&mut tx, 7001, id).await.unwrap_err().code(),
        Code::Aborted
    );
    tx.rollback().await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM student_profiles")
            .fetch_one(&pool)
            .await?,
        2
    );
    let mut tx = pool.begin().await?;
    let fresh = batches::preview(&mut tx, 7001, serde_json::from_value(intake())?).await?;
    let id = fresh["batchId"].as_str().unwrap().parse()?;
    let first = batches::apply(&mut tx, 7001, id).await?;
    assert_eq!(first, batches::apply(&mut tx, 7001, id).await?);
    assert_eq!(first["items"].as_array().unwrap().len(), 2);
    let promotion = json!({"kind":"PROMOTION","year":2025,"entries":[{"studentId":7003,"classId":201,"sourceRevision":1,"expectedRevision":0,"studentNumber":5,"effectiveDate":"2025-03-01"}]});
    let promote = batches::preview(&mut tx, 7001, serde_json::from_value(promotion)?).await?;
    let result =
        batches::apply(&mut tx, 7001, promote["batchId"].as_str().unwrap().parse()?).await?;
    assert_eq!(result["items"][0]["studentId"], 7003);
    tx.commit().await?;
    Ok(())
}
/// 동아리 신청·승인의 권한 범위와 기준 정보 수정 시 기대 리비전 검사를 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn club_approval_scope_and_catalog_versions(pool: PgPool) -> anyhow::Result<()> {
    school(&pool).await?;
    let mut tx = pool.begin().await?;
    let request = |id, body: Value| SchoolCatalogWrite {
        catalog: SchoolCatalog::Clubs as i32,
        id,
        fields_json: body.to_string(),
    };
    let club = catalog::save(
        &mut tx,
        request(None, json!({"name":"과학","code":"SCI","advisorId":7001})),
    )
    .await?;
    let id = club["id"].as_i64().unwrap();
    let action = |a: MembershipAction, user_id| ClubMembershipRequest {
        club_id: id,
        year: 2024,
        user_id,
        action: a as i32,
        after_id: 0,
    };
    clubs::membership(
        &mut tx,
        (7002, false),
        action(MembershipAction::Apply, None),
    )
    .await?;
    assert_eq!(
        clubs::membership(
            &mut tx,
            (7003, false),
            action(MembershipAction::Approve, Some(7002))
        )
        .await
        .unwrap_err()
        .code(),
        Code::PermissionDenied
    );
    clubs::membership(
        &mut tx,
        (7001, false),
        action(MembershipAction::Approve, Some(7002)),
    )
    .await?;
    assert_eq!(
        clubs::membership(
            &mut tx,
            (7001, false),
            action(MembershipAction::Members, None)
        )
        .await?["items"][0]["userId"],
        7002
    );
    clubs::membership(
        &mut tx,
        (7002, false),
        action(MembershipAction::Leave, None),
    )
    .await?;
    assert_eq!(
        clubs::membership(
            &mut tx,
            (7002, false),
            action(MembershipAction::History, None)
        )
        .await?["items"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        catalog::save(
            &mut tx,
            request(Some(id), json!({"active":false,"expectedRevision":1}))
        )
        .await?["revision"],
        2
    );
    assert_eq!(
        catalog::save(
            &mut tx,
            request(Some(id), json!({"active":true,"expectedRevision":1}))
        )
        .await
        .unwrap_err()
        .code(),
        Code::Aborted
    );
    assert_eq!(
        clubs::membership(
            &mut tx,
            (7002, false),
            action(MembershipAction::Apply, None)
        )
        .await
        .unwrap_err()
        .code(),
        Code::FailedPrecondition
    );
    tx.commit().await?;
    Ok(())
}

/// 기존 동아리의 알려진 가입·탈퇴 날짜와 등록된 식별자가 마이그레이션 뒤에도 유지되는지 확인한다.
#[sqlx::test(migrations = false)]
async fn migration_retains_known_club_dates_and_existing_identifiers(
    pool: PgPool,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(include_str!("../../migrations/0001_initial.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("../../migrations/0004_academics.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql("INSERT INTO users(id,name,account_type) VALUES(7,'학생','STUDENT');
        INSERT INTO academic_years(year,start_date,end_date) VALUES(2024,'2024-03-01','2025-02-28');
        INSERT INTO school_clubs(id,code,name) VALUES(10,'old','기존');
        INSERT INTO school_club_members(club_id,user_id,academic_year,joined_at,left_at) VALUES(10,7,2024,'2024-03-01','2024-06-01');")
        .execute(&mut *tx).await?;
    sqlx::raw_sql(include_str!("../../migrations/0007_academic_directory.sql"))
        .execute(&mut *tx)
        .await?;
    let old: Vec<(String, Option<i64>)> =
        sqlx::query_as("SELECT action,actor_id FROM club_application_history ORDER BY id")
            .fetch_all(&mut *tx)
            .await?;
    assert_eq!(
        old,
        vec![
            ("RECORDED_JOIN".into(), None),
            ("RECORDED_LEAVE".into(), None)
        ]
    );
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO school_clubs(name,code) VALUES('새 동아리','new') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(id, 11);
    tx.commit().await?;
    Ok(())
}

/// 동아리 외부 순번과 이력의 처리 주체는 해당 학생에게 발생한 전이만 나타낸다.
#[sqlx::test(migrations = "./migrations")]
async fn scoped_club_history_and_reapplication_window(pool: PgPool) -> anyhow::Result<()> {
    school(&pool).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO school_clubs(id,code,name,advisor_id) VALUES(11,'c11','과학',7001)")
        .execute(&mut *tx)
        .await?;
    let req = |a: MembershipAction| ClubMembershipRequest {
        club_id: 11,
        year: 2024,
        user_id: None,
        action: a as i32,
        after_id: 0,
    };
    for i in 1..=6_i64 {
        let change =
            clubs::membership(&mut tx, (7002, false), req(MembershipAction::Apply)).await?;
        assert_eq!(change["revision"], 2 * i - 1);
        if i == 1 {
            clubs::membership(&mut tx, (7003, false), req(MembershipAction::Apply)).await?;
        }
        clubs::membership(&mut tx, (7002, false), req(MembershipAction::Leave)).await?;
    }
    assert_eq!(
        clubs::membership(&mut tx, (7002, false), req(MembershipAction::Apply))
            .await
            .unwrap_err()
            .code(),
        Code::ResourceExhausted
    );
    let last = clubs::membership(&mut tx, (7002, false), req(MembershipAction::History)).await?;
    assert_eq!(last["items"][11]["id"], 12);
    assert_eq!(last["items"][11]["actorKind"], "SELF");
    assert_eq!(
        clubs::membership(&mut tx, (7001, false), req(MembershipAction::Applications)).await?["items"]
            [0]["userId"],
        7003
    );
    Ok(())
}

/// 직접 명단, 학번·교번 조회와 개인별 배정 이력이 같은 요청의 관리자와 조회 대상을 보존한다.
#[sqlx::test(migrations = "./migrations")]
async fn private_academic_reads_record_subject_resource_and_request(
    pool: PgPool,
) -> anyhow::Result<()> {
    use crate::rpc::academics::{
        ListPlacementsRequest, ProfileRequest, academics_server::Academics as _,
    };
    use crate::rpc::school::academic_directory_server::AcademicDirectory as _;
    school(&pool).await?;
    sqlx::raw_sql("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(7001,sha256('academic-reader'::bytea),now()+interval '1 hour');
        INSERT INTO user_permissions(user_id,permission_id) SELECT 7001,id FROM permissions WHERE code='core.academics.manage';
        INSERT INTO school_clubs(id,code,name,advisor_id) VALUES(71,'audit-club','동아리',7001)").execute(&pool).await?;
    fn auth<T>(input: T) -> Request<T> {
        let mut request = Request::new(input);
        request
            .metadata_mut()
            .insert("authorization", "Bearer academic-reader".parse().unwrap());
        request.metadata_mut().insert(
            "x-request-id",
            "4469d779-f462-45cb-b9bc-9300e1bb3be0".parse().unwrap(),
        );
        request
    }
    let mut tx = pool.begin().await?;
    place(&mut tx, 7001, move_to(101, 0, "2024-03-01")).await?;
    tx.commit().await?;
    let db = Database::from_pool(pool.clone());
    let directory = AcademicDirectory::new(db.clone());
    let api = crate::academics::Academics::new(db);
    api.get_profile(auth(ProfileRequest { user_id: 7002 }))
        .await?;
    api.list_placements(auth(ListPlacementsRequest {
        student_id: 7002,
        year: 2024,
        before_revision: None,
    }))
    .await?;
    directory
        .get_placement(auth(DirectoryPlacementRequest {
            student_id: Some(7002),
            date: Some("2024-03-02".into()),
        }))
        .await?;
    directory
        .get_roster(auth(roster(101, "2024-03-02")))
        .await?;
    for a in [
        MembershipAction::Members,
        MembershipAction::Applications,
        MembershipAction::History,
    ] {
        directory
            .club_membership(auth(ClubMembershipRequest {
                club_id: 71,
                year: 2024,
                user_id: Some(7002),
                action: a as i32,
                after_id: 0,
            }))
            .await?;
    }
    let matched:i64=sqlx::query_scalar("SELECT count(*) FROM audit_logs WHERE actor_user_id=7001 AND event_type='ACCESS' AND request_id='4469d779-f462-45cb-b9bc-9300e1bb3be0' AND (
        (action IN ('academic.profile_read','academic.history_read','academic.placement_read') AND resource_id='7002') OR
        (action='academic.roster_read' AND resource_id='101' AND data->>'date'='2024-03-02') OR
        (action IN ('club.members_read','club.applications_read','club.history_read') AND resource_id='71' AND data->>'academicYear'='2024'))").fetch_one(&pool).await?;
    assert_eq!(matched, 7);
    Ok(())
}
