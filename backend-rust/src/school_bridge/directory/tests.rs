//! 실제 PostgreSQL에 서비스·학급·교사를 만들고 gRPC 경계의 공유 범위를 검사한다.
use super::*;
use directory_grant::Target;

async fn setup_directory(pool: &PgPool) -> anyhow::Result<SchoolBridge> {
    let api = setup(pool).await?;
    sqlx::raw_sql("INSERT INTO users(id,name,account_type,status) VALUES
        (904,'교과','TEACHER','ACTIVE'),(905,'동명','STUDENT','ACTIVE'),(906,'동명','STUDENT','ACTIVE'),(907,'다른 학생','STUDENT','ACTIVE');
        INSERT INTO teacher_profiles(user_id,employee_number) VALUES(904,'subject');
        INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES(904,sha256('subject'::bytea),now()+interval '1 day');
        INSERT INTO user_permissions(user_id,permission_id)
         SELECT u.id,p.id FROM users u CROSS JOIN permissions p WHERE u.id IN (903,904) AND p.code='school.groups.teach';
        INSERT INTO service_account_permissions
         SELECT a.id,p.id,now() FROM service_accounts a CROSS JOIN permissions p
           WHERE a.id IN (61,62) AND p.code IN ('service-account.groups.self','service-account.groups.teach');
        INSERT INTO departments(id,name,code) VALUES(41,'공학','engineering');
        UPDATE school_classes SET department_id=41 WHERE id=41;
        INSERT INTO school_clubs(id,name,code,advisor_id) VALUES(41,'연구','research',903);
        INSERT INTO school_club_members(club_id,user_id,academic_year) VALUES(41,905,2026);
        INSERT INTO enrollments(id,student_id,academic_year,class_id,placement_revision,student_number)
            VALUES(55,902,2026,41,2,1);
        INSERT INTO enrollment_placement_history(enrollment_id,revision,class_id,student_number,status,effective_date)
            VALUES(55,1,41,1,'ENROLLED',CURRENT_DATE-10),(55,2,42,1,'ENROLLED',CURRENT_DATE+10);")
       .execute(pool).await?;
    Ok(api)
}

async fn token(api: &SchoolBridge, user: &str, scope: &str) -> Result<String, Status> {
    Ok(api
        .delegate(call(
            DelegationRequest {
                service_id: 80,
                scope: scope.into(),
                class_id: None,
            },
            user,
        ))
        .await?
        .into_inner()
        .token)
}

async fn share(api: &SchoolBridge, id: i64, target: Target, granted: bool) -> Result<(), Status> {
    api.set_directory_grant(call(
        DirectoryGrant {
            group_id: id,
            target: Some(target),
            granted,
            expires_at_unix_seconds: None,
        },
        "admin",
    ))
    .await?;
    Ok(())
}

async fn custom(api: &SchoolBridge, members: Vec<i64>) -> Result<i64, Status> {
    let id = api
        .create_directory_group(call(
            NewDirectoryGroup {
                name: "참여자".into(),
                user_ids: members,
            },
            "admin",
        ))
        .await?
        .into_inner()
        .group_id;
    share(api, id, Target::TeacherId(904), true).await?;
    share(api, id, Target::ServiceId(80), true).await?;
    Ok(id)
}

async fn list(api: &SchoolBridge, selection_id: &str, service: &str) -> Result<Vec<i64>, Status> {
    let page = api
        .read_directory_selection(call(
            DirectoryRead {
                selection_id: selection_id.to_string(),
                ..Default::default()
            },
            service,
        ))
        .await?
        .into_inner();
    Ok(page.items.iter().map(|p| p.user_id).collect())
}

async fn mine(api: &SchoolBridge, token: &str) -> Result<Vec<String>, Status> {
    Ok(api
        .my_directory_selections(call(
            DirectorySelf {
                token: token.to_string(),
            },
            "svc",
        ))
        .await?
        .into_inner()
        .selection_ids)
}

#[sqlx::test(migrations = "./migrations")]
async fn directory_intersects_teacher_and_service_without_source_id_collision(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = setup_directory(&pool).await?;
    let teacher = token(&api, "teacher", "groups.teach").await?;
    let subject = token(&api, "subject", "groups.teach").await?;
    let child = token(&api, "child", "groups.self").await?;
    assert_eq!(
        token(&api, "child", "groups.teach")
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    let source = |kind: &str| {
        api.resolve_directory_group(call(
            DirectorySource {
                kind: kind.into(),
                source_id: 41,
            },
            "admin",
        ))
    };
    let class = source("CLASS").await?.into_inner().group_id;
    let club = source("CLUB").await?.into_inner().group_id;
    let department = source("DEPARTMENT").await?.into_inner().group_id;
    assert_ne!(class, club);
    assert_ne!(club, department);
    assert_ne!(class, department);
    let members = |auth: &str, id| {
        api.find_directory_users(call(
            DirectorySearch {
                token: auth.into(),
                group_id: Some(id),
                ..Default::default()
            },
            "svc",
        ))
    };
    assert_eq!(
        members(&teacher, class).await?.into_inner().items[0].user_id,
        902
    );
    assert_eq!(
        members(&child, class).await.unwrap_err().code(),
        Code::Unauthenticated
    );
    assert_eq!(
        members(&teacher, club).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert_eq!(
        members(&subject, class).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert_eq!(
        share(&api, class, Target::ServiceId(80), true)
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    share(&api, class, Target::TeacherId(904), true).await?;
    share(&api, club, Target::ServiceId(80), true).await?;
    share(&api, department, Target::ServiceId(80), true).await?;
    share(&api, department, Target::TeacherId(904), true).await?;
    assert_eq!(
        members(&teacher, club).await?.into_inner().items[0].user_id,
        905
    );
    assert_eq!(
        members(&subject, department).await?.into_inner().items[0].user_id,
        902
    );
    let groups = |after_id| {
        api.find_directory_groups(call(
            DirectorySearch {
                token: subject.clone(),
                after_id,
                limit: 1,
                ..Default::default()
            },
            "svc",
        ))
    };
    let first = groups(0).await?.into_inner();
    let last = groups(first.next_after_id.unwrap()).await?.into_inner();
    assert_eq!(first.items[0].group_id, class);
    assert_eq!(last.items[0].group_id, department);
    assert_eq!(last.next_after_id, None);
    let search = api
        .find_directory_users(call(
            DirectorySearch {
                token: subject.clone(),
                query: "test-user".into(),
                ..Default::default()
            },
            "svc",
        ))
        .await?
        .into_inner();
    assert_eq!(
        search.items,
        vec![DirectoryUser {
            user_id: 902,
            name: "학생".into()
        }]
    );
    let individual = |user_ids| {
        api.resolve_directory_users(call(
            DirectoryIds {
                token: subject.clone(),
                user_ids,
                ..Default::default()
            },
            "svc",
        ))
    };
    assert_eq!(
        individual(vec![902, 902]).await?.into_inner().items.len(),
        1
    );
    assert_eq!(
        individual(vec![902, 905]).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    share(&api, class, Target::TeacherId(903), false).await?;
    assert_eq!(
        members(&teacher, class).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    sqlx::query("DELETE FROM service_roster_scopes WHERE class_id=41")
        .execute(&pool)
        .await?;
    assert_eq!(
        members(&subject, class).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn directory_sync_preserves_individuals_excludes_and_rechecks_expiry(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = setup_directory(&pool).await?;
    let teacher = token(&api, "subject", "groups.teach").await?;
    let child = token(&api, "child", "groups.self").await?;
    let id = custom(&api, vec![905, 906, 907, 907, 903]).await?;
    let original = |mode: &str| {
        api.create_directory_selection(call(
            DirectorySelection {
                token: teacher.clone(),
                group_ids: vec![id, id],
                user_ids: vec![905],
                exclude_user_ids: vec![907],
                mode: mode.into(),
                limit: 1,
            },
            "svc",
        ))
    };
    let frozen = original("SNAPSHOT").await?.into_inner();
    assert_eq!(frozen.items[0].user_id, 903);
    assert_eq!(frozen.next_after_id, Some(903));
    let fixed = frozen.selection_id.unwrap();
    let live = original("SYNC").await?.into_inner().selection_id.unwrap();
    assert_eq!(list(&api, &live, "svc").await?, vec![903, 905, 906]);
    assert!(mine(&api, &child).await?.is_empty());
    let replace = || {
        api.replace_directory_members(call(
            DirectoryMembership {
                group_id: id,
                expected_revision: 1,
                user_ids: vec![902, 907],
            },
            "admin",
        ))
    };
    assert_eq!(replace().await?.into_inner().revision, 2);
    assert_eq!(replace().await.unwrap_err().code(), Code::Aborted);
    assert_eq!(list(&api, &live, "svc").await?, vec![902, 905]);
    assert_eq!(list(&api, &fixed, "svc").await?, vec![903, 905, 906]);
    assert_eq!(mine(&api, &child).await?, vec![live.clone()]);
    assert_eq!(
        list(&api, &live, "other").await.unwrap_err().code(),
        Code::NotFound
    );
    sqlx::query("UPDATE users SET status='STOPPED' WHERE id=905")
        .execute(&pool)
        .await?;
    assert_eq!(list(&api, &fixed, "svc").await?, vec![903, 906]);
    assert_eq!(list(&api, &live, "svc").await?, vec![902]);
    sqlx::query("UPDATE directory_teacher_grants SET expires_at=now()-interval '1 second'")
        .execute(&pool)
        .await?;
    assert!(mine(&api, &child).await?.is_empty());
    assert_eq!(
        list(&api, &fixed, "svc").await.unwrap_err().code(),
        Code::PermissionDenied
    );
    share(&api, id, Target::TeacherId(904), true).await?;
    assert_eq!(mine(&api, &child).await?, vec![live.clone()]);
    share(&api, id, Target::ServiceId(80), false).await?;
    assert_eq!(
        list(&api, &live, "svc").await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert!(mine(&api, &child).await?.is_empty());
    share(&api, id, Target::ServiceId(80), true).await?;
    sqlx::query("UPDATE user_permissions SET effect='DENY' WHERE user_id=904")
        .execute(&pool)
        .await?;
    assert_eq!(
        list(&api, &fixed, "svc").await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert!(mine(&api, &child).await?.is_empty());
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn directory_rejects_unapproved_ids_and_distinguishes_empty_from_revoked(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = setup_directory(&pool).await?;
    let teacher = token(&api, "subject", "groups.teach").await?;
    let child = token(&api, "child", "groups.self").await?;
    let id = custom(&api, vec![902]).await?;
    let create = |group_ids, user_ids, exclude_user_ids| {
        api.create_directory_selection(call(
            DirectorySelection {
                token: teacher.clone(),
                group_ids,
                user_ids,
                exclude_user_ids,
                mode: "SYNC".into(),
                limit: 500,
            },
            "svc",
        ))
    };
    assert_eq!(
        create(vec![], vec![], vec![]).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    assert_eq!(
        create(vec![id, 999], vec![], vec![])
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        create(vec![id], vec![907], vec![])
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    let empty = create(vec![id], vec![902], vec![902]).await?.into_inner();
    assert!(empty.items.is_empty());
    let empty = empty.selection_id.unwrap();
    assert!(list(&api, &empty, "svc").await?.is_empty());
    assert!(mine(&api, &child).await?.is_empty());
    let manual = create(vec![], vec![902], vec![])
        .await?
        .into_inner()
        .selection_id
        .unwrap();
    assert_eq!(mine(&api, &child).await?, vec![manual.clone()]);
    sqlx::query("UPDATE user_sessions SET revoked_at=now() WHERE user_id=904")
        .execute(&pool)
        .await?;
    assert_eq!(list(&api, &manual, "svc").await?, vec![902]);
    assert_eq!(
        create(vec![id], vec![], vec![]).await.unwrap_err().code(),
        Code::Unauthenticated
    );
    sqlx::query("UPDATE users SET status='STOPPED' WHERE id=904")
        .execute(&pool)
        .await?;
    assert!(mine(&api, &child).await?.is_empty());
    assert_eq!(
        list(&api, &manual, "svc").await.unwrap_err().code(),
        Code::PermissionDenied
    );
    Ok(())
}

/// 관리자 권한과 별개로 활성 교사 프로필이 필요하다. 본인 위임은 모든 활성 사용자에게 허용한다.
#[sqlx::test(migrations = "./migrations")]
async fn directory_teaching_requires_profile_and_service_scope_on_every_use(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = setup_directory(&pool).await?;
    sqlx::query("INSERT INTO user_permissions(user_id,permission_id) SELECT 901,id FROM permissions WHERE code='school.groups.teach'")
        .execute(&pool).await?;
    assert_eq!(
        token(&api, "admin", "groups.teach")
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    let general = token(&api, "admin", "groups.self").await?;
    assert!(mine(&api, &general).await?.is_empty());
    let teacher = token(&api, "subject", "groups.teach").await?;
    let id = custom(&api, vec![901, 903, 905]).await?;
    let response = api
        .create_directory_selection(call(
            DirectorySelection {
                token: teacher.clone(),
                group_ids: vec![id],
                mode: "SYNC".into(),
                ..Default::default()
            },
            "svc",
        ))
        .await?
        .into_inner();
    let selection = response.selection_id.unwrap();
    assert_eq!(mine(&api, &general).await?, vec![selection.clone()]);
    let after = api
        .read_directory_selection(call(
            DirectoryRead {
                selection_id: selection.clone(),
                after_id: 901,
                limit: 1,
                token: None,
            },
            "svc",
        ))
        .await?
        .into_inner();
    assert_eq!(after.items[0].user_id, 903);
    assert_eq!(after.next_after_id, Some(903));
    let resolve = || {
        api.resolve(call(
            ResolveRequest {
                token: teacher.clone(),
                scope: "groups.teach".into(),
                ..Default::default()
            },
            "svc",
        ))
    };
    assert_eq!(resolve().await?.into_inner().user_id, 904);
    sqlx::query("UPDATE users SET account_type='OFFICIAL' WHERE id=904")
        .execute(&pool)
        .await?;
    assert_eq!(resolve().await.unwrap_err().code(), Code::PermissionDenied);
    assert!(mine(&api, &general).await?.is_empty());
    sqlx::query("UPDATE users SET account_type='TEACHER' WHERE id=904")
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM service_account_permissions g USING permissions p WHERE g.service_account_id=61 AND g.permission_id=p.id AND p.code='service-account.groups.teach'").execute(&pool).await?;
    assert_eq!(
        list(&api, &selection, "svc").await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert!(mine(&api, &general).await?.is_empty());
    Ok(())
}

/// 두 교사가 모두 그룹과 개별 지정 근거를 공유받아야 한다. 서비스 동기화는 기존 계약을 유지한다.
#[sqlx::test(migrations = "./migrations")]
async fn directory_delegated_reader_needs_every_original_grant(pool: PgPool) -> anyhow::Result<()> {
    let api = setup_directory(&pool).await?;
    let owner = token(&api, "subject", "groups.teach").await?;
    let reader = token(&api, "teacher", "groups.teach").await?;
    let wrong_scope = token(&api, "child", "groups.self").await?;
    let group = custom(&api, vec![902, 905]).await?;
    let manual = custom(&api, vec![906]).await?;
    let select = |mode: &str| {
        api.create_directory_selection(call(
            DirectorySelection {
                token: owner.clone(),
                group_ids: vec![group],
                user_ids: vec![906],
                mode: mode.into(),
                ..Default::default()
            },
            "svc",
        ))
    };
    let sync = select("SYNC").await?.into_inner().selection_id.unwrap();
    let snapshot = select("SNAPSHOT").await?.into_inner().selection_id.unwrap();
    let read = |selection: &str, token: &str, after_id| {
        api.read_directory_selection(call(
            DirectoryRead {
                token: Some(token.into()),
                selection_id: selection.into(),
                after_id,
                limit: 1,
            },
            "svc",
        ))
    };
    assert_eq!(
        read(&sync, &owner, 0).await?.into_inner().items[0].user_id,
        902
    );
    assert_eq!(
        read(&sync, &reader, 0).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert_eq!(
        read(&sync, &wrong_scope, 0).await.unwrap_err().code(),
        Code::Unauthenticated
    );
    assert_eq!(
        read(&sync, "", 0).await.unwrap_err().code(),
        Code::Unauthenticated
    );
    share(&api, group, Target::TeacherId(903), true).await?;
    assert_eq!(
        read(&sync, &reader, 0).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    share(&api, manual, Target::TeacherId(903), true).await?;
    for id in [&sync, &snapshot] {
        let first = read(id, &reader, 0).await?.into_inner();
        assert_eq!(first.next_after_id, Some(902));
        assert_eq!(
            read(id, &reader, 902).await?.into_inner().items[0].user_id,
            905
        );
    }
    share(&api, manual, Target::TeacherId(903), false).await?;
    assert_eq!(
        read(&snapshot, &reader, 905).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert_eq!(list(&api, &snapshot, "svc").await?, vec![902, 905, 906]);
    share(&api, manual, Target::TeacherId(903), true).await?;
    share(&api, group, Target::TeacherId(904), false).await?;
    assert_eq!(
        read(&sync, &reader, 902).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert_eq!(
        list(&api, &sync, "svc").await.unwrap_err().code(),
        Code::PermissionDenied
    );
    Ok(())
}
