use super::*;
use sqlx::PgPool;
use tonic::Code;
fn call<T>(r: T, token: &str) -> Request<T> {
    let mut req = Request::new(r);
    req.metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    req
}
async fn setup(pool: &PgPool) -> anyhow::Result<SchoolBridge> {
    sqlx::raw_sql("INSERT INTO users(id,name,account_type,status) VALUES (901,'관리','OFFICIAL','ACTIVE'),(902,'학생','STUDENT','ACTIVE'),(903,'담임','TEACHER','ACTIVE');
    INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(901,sha256('admin'::bytea),now()+interval '1 day'),(902,sha256('child'::bytea),now()+interval '1 day'),(903,sha256('teacher'::bytea),now()+interval '1 day');
    INSERT INTO user_permissions(user_id,permission_id) SELECT 901,id FROM permissions WHERE code IN ('core.academics.manage','school.meals.manage');
    INSERT INTO student_profiles(user_id,student_id) VALUES(902,'test-user');
    INSERT INTO teacher_profiles(user_id,employee_number) VALUES(903,'test-teacher');
    INSERT INTO academic_years(year,start_date,end_date) VALUES(2026,'2026-01-01','2026-12-31');
    INSERT INTO school_classes(id,academic_year,grade,class_number,homeroom_teacher_id) VALUES(41,2026,1,1,903),(42,2026,1,2,NULL);
    INSERT INTO services(id,code,name,status) VALUES(80,'timetable','시간표','ACTIVE'),(81,'other','타서비스','ACTIVE');
    INSERT INTO service_accounts(id,service_id,client_id,name,status,token_hash) VALUES(61,80,'A','A','ACTIVE',sha256('svc'::bytea)),(62,81,'B','B','ACTIVE',sha256('other'::bytea));
    INSERT INTO service_account_permissions SELECT a.id,p.id,now() FROM service_accounts a CROSS JOIN permissions p WHERE a.id IN (61,62) AND p.code IN ('service-account.academic.roster.read','service-account.roster.delegated','service-account.meals.manage');
    INSERT INTO service_roster_scopes VALUES(80,41);").execute(pool).await?;
    Ok(SchoolBridge::new(Database::from_pool(pool.clone())))
}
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

#[sqlx::test(migrations = "./migrations")]
async fn removed_students_leave_no_profile_in_the_change_feed(pool: PgPool) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    sqlx::query("INSERT INTO enrollments(student_id,academic_year,class_id,placement_revision,student_number) VALUES(902,2026,41,1,4)").execute(&pool).await?;
    let snapshot = api.start_snapshot(call((), "svc")).await?.into_inner();
    sqlx::query("UPDATE enrollments SET status='LEAVE_OF_ABSENCE',placement_revision=2 WHERE student_id=902")
        .execute(&pool).await?;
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
    Ok(())
}
