//! PostgreSQL에서 학급 명단 스냅샷과 사용자 위임이 최신 권한·학적을 반영하는지 검증한다.

use super::*;
use sqlx::PgPool;
use tonic::Code;
/// 전달한 토큰을 인증 메타데이터에 담아 테스트용 gRPC 요청을 만든다.
fn call<T>(r: T, token: &str) -> Request<T> {
    let mut req = Request::new(r);
    req.metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    req
}
/// 학급·사용자·서비스와 위임 검사에 필요한 권한을 준비하고 실제 DB를 사용하는 핸들러를 만든다.
async fn setup(pool: &PgPool) -> anyhow::Result<SchoolBridge> {
    sqlx::raw_sql("INSERT INTO users(id,name,account_type,status) VALUES (901,'관리','OFFICIAL','ACTIVE'),(902,'학생','STUDENT','ACTIVE'),(903,'담임','TEACHER','ACTIVE');
    INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(901,sha256('admin'::bytea),now()+interval '1 day'),(902,sha256('child'::bytea),now()+interval '1 day'),(903,sha256('teacher'::bytea),now()+interval '1 day');
    INSERT INTO user_permissions(user_id,permission_id) SELECT 901,id FROM permissions WHERE code IN ('core.academics.manage','school.meals.manage');
    INSERT INTO student_profiles(user_id,student_id) VALUES(902,'test-user');
    INSERT INTO teacher_profiles(user_id,employee_number) VALUES(903,'test-teacher');
    INSERT INTO academic_years(year,start_date,end_date) VALUES(2026,CURRENT_DATE-120,CURRENT_DATE+120);
    INSERT INTO school_classes(id,academic_year,grade,class_number,homeroom_teacher_id) VALUES(41,2026,1,1,903),(42,2026,1,2,NULL);
    INSERT INTO services(id,code,name,status) VALUES(80,'timetable','시간표','ACTIVE'),(81,'other','타서비스','ACTIVE');
    INSERT INTO service_accounts(id,service_id,client_id,name,status,token_hash) VALUES(61,80,'A','A','ACTIVE',sha256('svc'::bytea)),(62,81,'B','B','ACTIVE',sha256('other'::bytea));
    INSERT INTO service_account_permissions SELECT a.id,p.id,now() FROM service_accounts a CROSS JOIN permissions p WHERE a.id IN (61,62) AND p.code IN ('service-account.academic.roster.read','service-account.roster.delegated','service-account.meals.manage');
    INSERT INTO service_roster_scopes VALUES(80,41);").execute(pool).await?;
    Ok(SchoolBridge::new(Database::from_pool(pool.clone())))
}
/// 커밋 전 학적 변경과 스냅샷 생성이 겹쳐도 변경이 누락되지 않고 반 이동은 승인 범위에 맞게 전달되는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn snapshot_fences_uncommitted_writes_and_filters_later_moves(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    let mut writer = pool.begin().await?;
    let id:i64=sqlx::query_scalar("INSERT INTO enrollments(student_id,academic_year,class_id,placement_revision,student_number) VALUES(902,2026,41,1,4) RETURNING id").fetch_one(&mut *writer).await?;
    let issue = api.start_snapshot(call((), "svc"));
    tokio::pin!(issue);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(40), &mut issue)
            .await
            .is_err()
    );
    writer.commit().await?;
    let snap = issue.await?.into_inner();
    let req = |after| PageRequest {
        snapshot_id: snap.snapshot_id.clone(),
        after,
        limit: 1,
    };
    let page = api.read_snapshot(call(req(0), "svc")).await?.into_inner();
    assert_eq!(
        (page.entries.len(), page.entries[0].student_number),
        (1, Some(4))
    );
    sqlx::query("UPDATE enrollments SET placement_revision=2,student_number=8 WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE enrollments SET placement_revision=3,class_id=42 WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    let first = api
        .read_changes(call(req(snap.change_cursor), "svc"))
        .await?
        .into_inner();
    assert!(first.has_more);
    assert_eq!(first.entries[0].student_number, Some(8));
    let second = api
        .read_changes(call(req(first.next_cursor), "svc"))
        .await?
        .into_inner();
    assert!(!second.has_more);
    assert_eq!(second.entries[0].operation, "REMOVE");
    assert_eq!(second.entries[0].student_id, None);
    assert_eq!(second.entries[0].class_id, None);
    assert_eq!(
        api.read_snapshot(call(req(0), "svc")).await?.into_inner(),
        page
    );
    assert_eq!(
        api.read_changes(call(req(0), "svc"))
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    assert_eq!(
        api.read_snapshot(call(req(0), "other"))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    api.set_roster_scope(call(
        RosterScope {
            service_id: 80,
            class_id: 41,
            granted: false,
            expected_revision: Some(0),
        },
        "admin",
    ))
    .await?;
    assert_eq!(
        api.read_snapshot(call(req(0), "svc"))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    Ok(())
}
/// 발급된 위임도 작업·학급·세션·사용자 권한이 현재 조건과 맞지 않으면 거절되는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn delegation_rechecks_scope_resource_session_and_user_permission(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    let issue = |user, scope: &str, class_id| {
        api.delegate(call(
            DelegationRequest {
                service_id: 80,
                scope: scope.to_string(),
                class_id,
            },
            user,
        ))
    };
    assert_eq!(
        issue("child", "roster.delegated", Some(41))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        issue("teacher", "roster.delegated", Some(42))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    let token = issue("teacher", "roster.delegated", Some(41))
        .await?
        .into_inner()
        .token;
    let r = ResolveRequest {
        token,
        scope: "roster.delegated".into(),
        class_id: Some(41),
        after: 0,
        limit: 50,
        week_of: None,
    };
    assert_eq!(
        api.resolve(call(r.clone(), "svc"))
            .await?
            .into_inner()
            .user_id,
        903
    );
    assert_eq!(
        api.resolve(call(r.clone(), "other"))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    sqlx::query("UPDATE school_classes SET homeroom_teacher_id=NULL WHERE id=41")
        .execute(&pool)
        .await?;
    assert_eq!(
        api.delegated_roster(call(r, "svc"))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    let token = issue("admin", "meals.manage", None)
        .await?
        .into_inner()
        .token;
    let r = ResolveRequest {
        token,
        scope: "meals.manage".into(),
        ..Default::default()
    };
    sqlx::query("DELETE FROM user_permissions USING permissions p WHERE user_permissions.permission_id=p.id AND p.code='school.meals.manage'").execute(&pool).await?;
    assert_eq!(
        api.resolve(call(r.clone(), "svc"))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    sqlx::query("UPDATE user_sessions SET revoked_at=now() WHERE user_id=901")
        .execute(&pool)
        .await?;
    assert_eq!(
        api.resolve(call(r, "svc")).await.unwrap_err().code(),
        Code::Unauthenticated
    );
    Ok(())
}

/// 현재 담임과 담당 학급을 사용해 명단 위임 검증 요청을 준비한다.
async fn teacher_delegation(api: &SchoolBridge) -> Result<ResolveRequest, Status> {
    let request = DelegationRequest {
        service_id: 80,
        scope: "roster.delegated".into(),
        class_id: Some(41),
    };
    let delegated = api.delegate(call(request.clone(), "teacher")).await?;
    Ok(ResolveRequest {
        token: delegated.into_inner().token,
        scope: request.scope,
        class_id: request.class_id,
        ..Default::default()
    })
}

/// 자격 증명을 잠그는 동안 회수된 권한은 잠금 전 스냅샷을 사용해 통과할 수 없다.
#[sqlx::test(migrations = "./migrations")]
async fn delegation_checks_grants_after_waiting_for_account(pool: PgPool) -> anyhow::Result<()> {
    use std::time::Duration;

    let api = setup(&pool).await?;
    let mut request = teacher_delegation(&api).await?;
    let mut admin = pool.begin().await?;
    let pid: i32 =
        sqlx::query_scalar("SELECT pg_backend_pid() FROM service_accounts WHERE id=61 FOR UPDATE")
            .fetch_one(&mut *admin)
            .await?;
    let revoke = async {
        // 임의의 지연 대신 검증 트랜잭션이 실제로 잠금을 기다리는 시점을 확인한다.
        tokio::time::timeout(Duration::from_secs(8), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted AND $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(pid)
            .fetch_one(&mut *admin)
            .await?
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<_, sqlx::Error>(())
        })
        .await??;
        sqlx::raw_sql(
            "DELETE FROM service_account_permissions g USING permissions p
             WHERE g.permission_id=p.id AND g.service_account_id=61
               AND p.code='service-account.roster.delegated';
             UPDATE service_accounts SET credential_revision=credential_revision+1 WHERE id=61;",
        )
        .execute(&mut *admin)
        .await?;
        admin.commit().await?;
        anyhow::Ok(())
    };
    let (committed, result) = tokio::join!(revoke, api.resolve(call(request.clone(), "svc")));
    committed?;
    assert_eq!(result.unwrap_err().code(), Code::PermissionDenied);
    assert_eq!(
        teacher_delegation(&api).await.unwrap_err().code(),
        Code::PermissionDenied
    );

    // 권한 없는 계정은 토큰의 형식·유효성도 구분할 수 없다.
    request.token.clear();
    assert_eq!(
        api.resolve(call(request, "svc")).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    let uses: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_logs WHERE action='delegation.used'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(uses, 0);
    Ok(())
}

/// 정책·계정·토큰 검사 순서와 발급 후 비활성화된 정책의 즉시 차단을 보장한다.
#[sqlx::test(migrations = "./migrations")]
async fn delegation_rejects_inactive_scope_and_invalid_credentials(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    let request = teacher_delegation(&api).await?;
    let check = |r, token| api.resolve(call(r, token));
    let invalid_date = ResolveRequest {
        week_of: Some("2026-01-12".into()),
        ..request.clone()
    };
    assert_eq!(
        check(invalid_date, "unknown").await.unwrap_err().code(),
        Code::InvalidArgument
    );
    assert_eq!(
        check(request.clone(), "unknown").await.unwrap_err().code(),
        Code::Unauthenticated
    );
    let malformed = ResolveRequest {
        token: String::new(),
        ..request.clone()
    };
    assert_eq!(
        check(malformed, "svc").await.unwrap_err().code(),
        Code::Unauthenticated
    );
    sqlx::query(
        "UPDATE permissions SET is_active=FALSE WHERE code='service-account.roster.delegated'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        check(request, "svc").await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert_eq!(
        teacher_delegation(&api).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    Ok(())
}

/// 두 서비스가 승인된 같은 학적 기능을 사용하더라도 위임 토큰과 서비스 권한은 공유하지 않는다.
#[sqlx::test(migrations = "./migrations")]
async fn self_placements_are_scoped_and_preserve_legacy_week(pool: PgPool) -> anyhow::Result<()> {
    const SCOPE: &str = "academic.placements.self";
    let api = setup(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO service_account_permissions(service_account_id,permission_id)
         SELECT a.id,p.id FROM service_accounts a CROSS JOIN permissions p
         WHERE a.id IN (61,62) AND p.code IN ('service-account.academic.placements.self','service-account.timetable.self');
         INSERT INTO enrollments(id,student_id,academic_year,class_id,placement_revision,student_number)
         VALUES (11,902,2026,42,2,1);",
    )
    .execute(&pool)
    .await?;
    let monday: time::Date = sqlx::query_scalar("SELECT date_trunc('week',CURRENT_DATE)::date - 7")
        .fetch_one(&pool)
        .await?;
    sqlx::query(
        "INSERT INTO enrollment_placement_history(enrollment_id,revision,class_id,status,effective_date)
         VALUES (11,1,41,'ENROLLED',$1::date+1),(11,2,42,'ENROLLED',$1::date+3)",
    )
    .bind(monday)
    .execute(&pool)
    .await?;
    let issue = |service_id, scope: &str| {
        api.delegate(call(
            DelegationRequest {
                service_id,
                scope: scope.to_owned(),
                class_id: None,
            },
            "child",
        ))
    };
    // 요청한 날짜가 수요일이어도 월요일부터 7일이며, 화요일 첫 배정과 목요일 반 이동을 반영한다.
    let request = |token, scope: &str| ResolveRequest {
        token,
        scope: scope.to_owned(),
        week_of: Some((monday + time::Duration::days(2)).to_string()),
        ..Default::default()
    };
    let first = request(issue(80, SCOPE).await?.into_inner().token, SCOPE);
    let second = request(issue(81, SCOPE).await?.into_inner().token, SCOPE);
    let legacy = request(
        issue(80, "timetable.self").await?.into_inner().token,
        "timetable.self",
    );
    let subject = api.resolve(call(first.clone(), "svc")).await?.into_inner();
    assert_eq!(
        (subject.user_id, subject.service_id, subject.is_student),
        (902, 80, Some(true))
    );
    assert_eq!(subject.class_id, Some(42));
    assert_eq!(subject.days.len(), 7);
    assert_eq!(subject.days[0].date, monday.to_string());
    assert_eq!(
        subject
            .days
            .iter()
            .map(|day| day.class_id)
            .collect::<Vec<_>>(),
        [
            None,
            Some(41),
            Some(41),
            Some(42),
            Some(42),
            Some(42),
            Some(42)
        ]
    );
    assert_eq!(
        api.resolve(call(legacy, "svc")).await?.into_inner(),
        subject
    );
    let other = api
        .resolve(call(second.clone(), "other"))
        .await?
        .into_inner();
    assert_eq!(other.service_id, 81);
    assert_eq!(other.days, subject.days);
    for (request, token) in [
        (first.clone(), "other"),
        (second.clone(), "svc"),
        (request(first.token.clone(), "timetable.self"), "svc"),
    ] {
        assert_eq!(
            api.resolve(call(request, token)).await.unwrap_err().code(),
            Code::Unauthenticated
        );
    }
    sqlx::query(
        "DELETE FROM service_account_permissions g USING permissions p
         WHERE g.permission_id=p.id AND g.service_account_id=61 AND p.code='service-account.academic.placements.self'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        api.resolve(call(first, "svc")).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert_eq!(
        issue(80, SCOPE).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert_eq!(
        api.resolve(call(second, "other")).await?.into_inner(),
        other
    );
    Ok(())
}

/// 본인 확인용 토큰은 학생 여부만 확인할 수 있고, 정책 확대 후에도 배정 정보를 새로 얻지 못한다.
#[sqlx::test(migrations = "./migrations")]
async fn identity_delegation_does_not_inherit_placement_access(pool: PgPool) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    sqlx::query(
        "INSERT INTO service_account_permissions(service_account_id,permission_id)
         SELECT 61,id FROM permissions WHERE code='service-account.oj.self'",
    )
    .execute(&pool)
    .await?;
    let issue = |user| {
        api.delegate(call(
            DelegationRequest {
                service_id: 80,
                scope: "oj.self".into(),
                class_id: None,
            },
            user,
        ))
    };
    let mut request = ResolveRequest {
        scope: "oj.self".into(),
        ..Default::default()
    };
    for (user, student) in [("teacher", false), ("child", true)] {
        request.token = issue(user).await?.into_inner().token;
        let subject = api
            .resolve(call(request.clone(), "svc"))
            .await?
            .into_inner();
        assert_eq!(subject.is_student, Some(student));
        assert!(subject.class_id.is_none() && subject.days.is_empty());
    }
    request.week_of = Some("2026-04-01".into());
    assert_eq!(
        api.resolve(call(request.clone(), "svc"))
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    sqlx::query("UPDATE permissions SET delegation_self_placements=TRUE WHERE code='service-account.oj.self'")
        .execute(&pool).await?;
    assert_eq!(
        api.resolve(call(request, "svc")).await.unwrap_err().code(),
        Code::Unauthenticated
    );
    Ok(())
}

/// 카탈로그에서 새 위임 정책을 추가하고 기존 토큰에 정책 변경을 적용한다.
#[sqlx::test(migrations = "./migrations")]
async fn delegation_follows_new_catalog_policy(pool: PgPool) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO permissions(code,name,is_system) VALUES
            ('service-account.exports.publish','Export publication',TRUE),
            ('exports.approve','Approve export publication',TRUE);
         INSERT INTO service_account_permissions(service_account_id,permission_id)
            SELECT 61,id FROM permissions WHERE code='service-account.exports.publish';",
    )
    .execute(&pool)
    .await?;
    let issue = |user| {
        api.delegate(call(
            DelegationRequest {
                service_id: 80,
                scope: "exports.publish".into(),
                class_id: None,
            },
            user,
        ))
    };
    assert_eq!(
        issue("admin").await.unwrap_err().code(),
        Code::InvalidArgument
    );
    sqlx::query(
        "UPDATE permissions SET delegation_enabled=TRUE, delegation_user_permission_id=(
             SELECT id FROM permissions WHERE code='exports.approve')
         WHERE code='service-account.exports.publish'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        issue("admin").await.unwrap_err().code(),
        Code::PermissionDenied
    );
    sqlx::query(
        "INSERT INTO user_permissions(user_id,permission_id)
         SELECT 901,id FROM permissions WHERE code='exports.approve'",
    )
    .execute(&pool)
    .await?;
    let resolved = ResolveRequest {
        token: issue("admin").await?.into_inner().token,
        scope: "exports.publish".into(),
        ..Default::default()
    };
    let subject = api
        .resolve(call(resolved.clone(), "svc"))
        .await?
        .into_inner();
    assert_eq!((subject.user_id, subject.service_id), (901, 80));
    sqlx::query(
        "UPDATE permissions SET delegation_enabled=FALSE, delegation_user_permission_id=NULL
         WHERE code='service-account.exports.publish'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        api.resolve(call(resolved, "svc")).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    Ok(())
}

/// 조회 범위를 떠난 학생의 제거 항목에 프로필 값이 노출되지 않는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn removed_students_leave_no_profile_in_the_change_feed(pool: PgPool) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    sqlx::query("INSERT INTO enrollments(student_id,academic_year,class_id,placement_revision,student_number) VALUES(902,2026,41,1,4)").execute(&pool).await?;
    let snapshot = api.start_snapshot(call((), "svc")).await?.into_inner();
    sqlx::query("UPDATE enrollments SET status='LEAVE_OF_ABSENCE',placement_revision=2 WHERE student_id=902")
        .execute(&pool).await?;
    sqlx::query("UPDATE enrollments SET placement_revision=3 WHERE student_id=902")
        .execute(&pool)
        .await?;
    let page = api
        .read_changes(call(
            PageRequest {
                snapshot_id: snapshot.snapshot_id,
                after: snapshot.change_cursor,
                limit: 50,
            },
            "svc",
        ))
        .await?
        .into_inner();
    assert_eq!(page.entries.len(), 1);
    let entry = &page.entries[0];
    assert_eq!(entry.operation, "REMOVE");
    assert!(entry.enrollment_id > 0);
    assert_eq!(entry.revision, 2);
    assert_eq!(
        (
            entry.student_id,
            entry.academic_year,
            entry.class_id,
            entry.student_number,
            entry.status.as_deref()
        ),
        (None, None, None, None, None)
    );
    Ok(())
}

/// 학년도가 끝난 학급은 담임 위임이 유효해도 현재 명단에서 학생이 사라지는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn current_delegated_roster_ends_with_the_academic_year(pool: PgPool) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    sqlx::raw_sql("UPDATE academic_years SET start_date=CURRENT_DATE-400,end_date=CURRENT_DATE-10 WHERE year=2026;
        INSERT INTO enrollments(id,student_id,academic_year,class_id,placement_revision) VALUES(81,902,2026,41,1);
        INSERT INTO enrollment_placement_history(enrollment_id,revision,class_id,status,effective_date)
            VALUES(81,1,41,'ENROLLED',CURRENT_DATE-350);").execute(&pool).await?;
    let auth = api
        .delegate(call(
            DelegationRequest {
                service_id: 80,
                scope: "roster.delegated".into(),
                class_id: Some(41),
            },
            "teacher",
        ))
        .await?
        .into_inner();
    let page = api
        .delegated_roster(call(
            ResolveRequest {
                scope: "roster.delegated".into(),
                class_id: Some(41),
                token: auth.token,
                limit: 50,
                ..Default::default()
            },
            "svc",
        ))
        .await?
        .into_inner();
    assert!(
        page.entries.is_empty(),
        "닫힌 학년도의 학생이 오늘 명단에 포함됨"
    );
    let subject:(i64,i64)=sqlx::query_as("SELECT actor_user_id,actor_service_account_id FROM audit_logs WHERE action='delegation.used' AND resource_type='roster.delegated'").fetch_one(&pool).await?;
    assert_eq!(subject, (903, 61));
    Ok(())
}

/// 승인 밖 변경은 빈 페이지의 커서와 기존 스냅샷의 식별자를 바꾸지 않는다.
#[sqlx::test(migrations = "./migrations")]
async fn scope_local_cursor_and_audit_ignore_unrelated_changes(pool: PgPool) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    let first = api.start_snapshot(call((), "svc")).await?.into_inner();
    sqlx::query("INSERT INTO enrollments(student_id,academic_year,class_id,placement_revision) VALUES(902,2026,42,1)").execute(&pool).await?;
    let next = api.start_snapshot(call((), "svc")).await?.into_inner();
    assert_eq!(first, next);
    let r = PageRequest {
        snapshot_id: first.snapshot_id.clone(),
        after: first.change_cursor,
        limit: 10,
    };
    let page = api.read_changes(call(r, "svc")).await?.into_inner();
    assert_eq!(
        (page.entries.len(), page.next_cursor),
        (0, first.change_cursor)
    );
    api.set_roster_scope(call(
        RosterScope {
            service_id: 80,
            class_id: 41,
            granted: true,
            expected_revision: Some(0),
        },
        "admin",
    ))
    .await?;
    let actions: Vec<String> = sqlx::query_scalar("SELECT action FROM audit_logs ORDER BY id")
        .fetch_all(&pool)
        .await?;
    assert_eq!(
        actions,
        ["roster.snapshot_created", "roster.snapshot_reused"]
    );
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn old_year_snapshot_and_live_delegation_limit(pool: PgPool) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    let previous = api.start_snapshot(call((), "svc")).await?.into_inner();
    sqlx::raw_sql("UPDATE academic_years SET start_date=CURRENT_DATE-400,end_date=CURRENT_DATE-10;
        INSERT INTO enrollments(student_id,academic_year,class_id,placement_revision) VALUES(902,2026,41,1);").execute(&pool).await?;
    assert_eq!(
        api.read_snapshot(call(
            PageRequest {
                snapshot_id: previous.snapshot_id,
                after: 0,
                limit: 5
            },
            "svc"
        ))
        .await
        .unwrap_err()
        .code(),
        Code::NotFound
    );
    let snap = api.start_snapshot(call((), "svc")).await?.into_inner();
    let page = api
        .read_snapshot(call(
            PageRequest {
                snapshot_id: snap.snapshot_id,
                after: 0,
                limit: 5,
            },
            "svc",
        ))
        .await?
        .into_inner();
    assert!(page.entries.is_empty());
    let req = || {
        call(
            DelegationRequest {
                service_id: 80,
                scope: "roster.delegated".into(),
                class_id: Some(41),
            },
            "teacher",
        )
    };
    for _ in 0..32 {
        api.delegate(req()).await?;
    }
    assert_eq!(
        api.delegate(req()).await.unwrap_err().code(),
        Code::ResourceExhausted
    );
    Ok(())
}

#[path = "directory/tests.rs"]
mod directory_tests;
