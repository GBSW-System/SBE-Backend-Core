use super::*;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tonic::Code;

fn bearer<T>(name: &str, body: T) -> Request<T> {
    let mut req = Request::new(body);
    req.metadata_mut()
        .insert("authorization", format!("Bearer {name}").parse().unwrap());
    req
}

async fn setup(pool: &PgPool) -> anyhow::Result<Workflows> {
    sqlx::raw_sql(
        "INSERT INTO users (id,name,account_type,status) VALUES
             (71,'Administrator','OTHER','ACTIVE'), (72,'Applicant','STUDENT','ACTIVE'),
             (73,'Reviewer','OTHER','ACTIVE'), (74,'Unassigned','OTHER','ACTIVE'),
             (75,'Homeroom teacher','TEACHER','ACTIVE');
         INSERT INTO user_permissions (user_id, permission_id)
             SELECT 71,id FROM permissions WHERE code IN ('core.calendar.manage','core.applications.manage');
         INSERT INTO user_permissions (user_id, permission_id)
             SELECT users.id,p.id FROM (VALUES(73),(74)) users(id) CROSS JOIN permissions p
             WHERE p.code='core.applications.review';
         INSERT INTO services (id,code,name,status) VALUES
             (71,'calendar-a','Calendar A','ACTIVE'), (72,'calendar-b','Calendar B','ACTIVE');
         INSERT INTO service_accounts (id,service_id,client_id,name,status,token_hash) VALUES
             (71,71,'calendar-a','Calendar A','ACTIVE',sha256('calendar-a'::bytea)),
             (72,72,'calendar-b','Calendar B','ACTIVE',sha256('calendar-b'::bytea));
         INSERT INTO service_account_permissions (service_account_id,permission_id)
             SELECT a.id,p.id FROM service_accounts a CROSS JOIN permissions p
             WHERE a.id IN (71,72) AND p.code='service-account.calendar.write';
         INSERT INTO academic_years(year,start_date,end_date,status)
             VALUES(2026,(now() AT TIME ZONE 'Asia/Seoul')::date - 10,(now() AT TIME ZONE 'Asia/Seoul')::date + 50,'ACTIVE');
         INSERT INTO school_classes(id,academic_year,grade,class_number,homeroom_teacher_id)
             VALUES (71,2026,1,1,75), (72,2026,1,2,NULL);
         INSERT INTO student_profiles(user_id,student_id) VALUES(72,'calendar-student');
         INSERT INTO enrollments(id,student_id,academic_year,class_id,placement_revision) VALUES(71,72,2026,71,1);
         INSERT INTO enrollment_placement_history(enrollment_id,revision,class_id,status,effective_date)
             VALUES(71,1,71,'ENROLLED',(now() AT TIME ZONE 'Asia/Seoul')::date-1);
         INSERT INTO service_roster_scopes(service_id,class_id) VALUES(71,71),(72,71);",
    ).execute(pool).await?;
    for user in 71..=75i64 {
        let hash = Sha256::digest(format!("workflow-test-{user}"));
        sqlx::query("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES($1,$2,now()+interval '1 hour')")
            .bind(user).bind(&hash[..]).execute(pool).await?;
    }
    Ok(Workflows::new(Database::from_pool(pool.clone())))
}

fn auth<T>(user: i64, body: T) -> Request<T> {
    bearer(&format!("workflow-test-{user}"), body)
}

#[sqlx::test(migrations = "./migrations")]
async fn calendar_uses_audience_source_versions_and_expected_revision(
    pool: PgPool,
) -> anyhow::Result<()> {
    let workflows = setup(&pool).await?;
    let today = OffsetDateTime::now_utc().unix_timestamp();
    let window = || CalendarQuery {
        from_unix_seconds: today - 100,
        until_unix_seconds: today + 3600,
        before_id: None,
    };
    let entry = |audience: &str, class_id, user_id| CalendarInput {
        title: "제출 마감".into(),
        description: "테스트".into(),
        start_at_unix_seconds: today,
        end_at_unix_seconds: today + 3000,
        audience: audience.into(),
        class_id,
        user_id,
        cancelled: false,
    };
    let create = |event| CalendarSave {
        id: None,
        expected_revision: None,
        event: Some(event),
        original_event_id: None,
    };
    let update = |id, expected_revision, event| CalendarSave {
        id: Some(id),
        expected_revision: Some(expected_revision),
        event: Some(event),
        original_event_id: None,
    };

    assert_eq!(
        workflows
            .list_calendar(Request::new(window()))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    assert_eq!(
        workflows
            .save_calendar(auth(74, create(entry("SCHOOL", None, None))))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    workflows
        .save_calendar(auth(71, create(entry("SCHOOL", None, None))))
        .await?;
    assert_service_calendar_boundary(&workflows, &pool, &entry, &create, &update, &window).await?;
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn service_calendar_create_replays_original_revision_once_per_service(
    pool: PgPool,
) -> anyhow::Result<()> {
    let workflows = setup(&pool).await?;
    let key = "stbe:deadline.5";
    let input = CalendarInput {
        title: "Submit homework".into(),
        description: "  Bring a printout  ".into(),
        start_at_unix_seconds: 1_800_000_000,
        end_at_unix_seconds: 1_800_003_600,
        audience: "CLASS".into(),
        class_id: Some(71),
        ..Default::default()
    };
    let create = |key: &str| CalendarSave {
        original_event_id: Some(key.into()),
        event: Some(input.clone()),
        ..Default::default()
    };
    let request = || bearer("calendar-a", create(key));

    let (first, second) = tokio::join!(
        workflows.save_service_calendar(request()),
        workflows.save_service_calendar(request())
    );
    let original = first?.into_inner();
    assert_eq!(original, second?.into_inner());
    assert_eq!(original.revision, 1);
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM calendar_events WHERE source_service_id=71 AND original_event_id=$1),
                (SELECT count(*) FROM calendar_event_revisions WHERE event_id=$2),
                (SELECT count(*) FROM audit_logs WHERE action='calendar.saved' AND resource_id=$2::bigint::text)",
    )
    .bind(key)
    .bind(original.id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(counts, (1, 1, 1));

    let other = workflows
        .save_service_calendar(bearer("calendar-b", create(key)))
        .await?
        .into_inner();
    assert_ne!(original.id, other.id);

    let changed = CalendarInput {
        title: "Deadline moved".into(),
        ..input.clone()
    };
    let update = CalendarSave {
        id: Some(original.id),
        expected_revision: Some(1),
        event: Some(changed.clone()),
        original_event_id: None,
    };
    assert_eq!(
        workflows
            .save_service_calendar(bearer("calendar-a", update.clone()))
            .await?
            .into_inner()
            .revision,
        2
    );
    assert_eq!(
        original,
        workflows
            .save_service_calendar(request())
            .await?
            .into_inner()
    );

    let conflicting_create = CalendarSave {
        event: Some(changed),
        ..create(key)
    };
    assert_eq!(
        workflows
            .save_service_calendar(bearer("calendar-a", conflicting_create))
            .await
            .unwrap_err()
            .code(),
        Code::AlreadyExists
    );
    for invalid_request in [
        create("bad id"),
        CalendarSave {
            original_event_id: Some(key.into()),
            ..update
        },
    ] {
        assert_eq!(
            workflows
                .save_service_calendar(bearer("calendar-a", invalid_request))
                .await
                .unwrap_err()
                .code(),
            Code::InvalidArgument
        );
    }
    assert_eq!(
        workflows
            .save_calendar(auth(71, create(key)))
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );

    sqlx::query("DELETE FROM service_roster_scopes WHERE service_id=71 AND class_id=71")
        .execute(&pool)
        .await?;
    assert_eq!(
        workflows
            .save_service_calendar(request())
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE action='calendar.saved' AND resource_id=$1::bigint::text",
    ).bind(original.id).fetch_one(&pool).await?;
    assert_eq!(audit_count, 2);
    Ok(())
}

async fn assert_service_calendar_boundary(
    workflows: &Workflows,
    pool: &PgPool,
    entry: &impl Fn(&str, Option<i64>, Option<i64>) -> CalendarInput,
    create: &impl Fn(CalendarInput) -> CalendarSave,
    update: &impl Fn(i64, i64, CalendarInput) -> CalendarSave,
    window: &impl Fn() -> CalendarQuery,
) -> anyhow::Result<()> {
    workflows
        .save_calendar(auth(71, create(entry("USER", None, Some(72)))))
        .await?;
    assert_eq!(
        workflows
            .save_service_calendar(bearer("calendar-a", create(entry("SCHOOL", None, None))))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        workflows
            .save_service_calendar(bearer("calendar-a", create(entry("CLASS", Some(72), None))))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    let scoped = workflows
        .save_service_calendar(bearer("calendar-a", create(entry("CLASS", Some(71), None))))
        .await?
        .into_inner();
    assert_eq!(scoped.source_service_id, Some(71));
    assert_eq!(
        workflows
            .list_calendar(auth(72, window()))
            .await?
            .into_inner()
            .items
            .len(),
        3
    );
    assert_eq!(
        workflows
            .list_calendar(auth(74, window()))
            .await?
            .into_inner()
            .items
            .len(),
        1
    );
    assert_eq!(
        workflows
            .list_calendar(auth(75, window()))
            .await?
            .into_inner()
            .items
            .len(),
        2
    );

    assert_eq!(
        workflows
            .save_service_calendar(bearer(
                "calendar-b",
                update(scoped.id, 1, entry("CLASS", Some(71), None))
            ))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    let mut cancelled = entry("CLASS", Some(71), None);
    cancelled.cancelled = true;
    let edit = || bearer("calendar-a", update(scoped.id, 1, cancelled.clone()));
    let (first, second) = tokio::join!(
        workflows.save_service_calendar(edit()),
        workflows.save_service_calendar(edit())
    );
    let statuses = [first, second];
    assert_eq!(statuses.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        statuses
            .iter()
            .find_map(|result| result.as_ref().err())
            .unwrap()
            .code(),
        Code::Aborted
    );
    assert_eq!(
        workflows
            .list_calendar(auth(72, window()))
            .await?
            .into_inner()
            .items
            .len(),
        2
    );
    let manager_view = workflows
        .list_managed_calendar(auth(71, window()))
        .await?
        .into_inner();
    assert_eq!(manager_view.items.len(), 3);
    let service_view = workflows
        .list_service_calendar(bearer("calendar-a", window()))
        .await?
        .into_inner();
    assert_eq!(service_view.items.len(), 1);
    assert!(service_view.items[0].event.as_ref().unwrap().cancelled);
    assert!(
        workflows
            .list_service_calendar(bearer("calendar-b", window()))
            .await?
            .into_inner()
            .items
            .is_empty()
    );
    let history = || WorkflowHistoryQuery {
        id: scoped.id,
        before: None,
    };
    let versions = workflows
        .list_service_calendar_history(bearer("calendar-a", history()))
        .await?
        .into_inner()
        .items;
    assert_eq!(
        versions
            .iter()
            .map(|event| event.revision)
            .collect::<Vec<_>>(),
        vec![2, 1]
    );
    sqlx::query("DELETE FROM service_roster_scopes WHERE service_id=71 AND class_id=71")
        .execute(pool)
        .await?;
    assert_eq!(
        workflows
            .list_service_calendar_history(bearer("calendar-a", history()))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn applications_pin_form_revision_and_only_owner_or_assigned_reviewer_can_read(
    pool: PgPool,
) -> anyhow::Result<()> {
    let workflows = setup(&pool).await?;
    let today = OffsetDateTime::now_utc().unix_timestamp();
    let form = || WorkflowInput {
        code: "equipment.loan".into(),
        title: "장비 대여".into(),
        description: "신청 조건".into(),
        class_id: Some(71),
        opens_at_unix_seconds: today - 60,
        closes_at_unix_seconds: today + 1000,
        active: true,
        reviewer_ids: vec![73],
    };
    let created = workflows
        .save_workflow(auth(
            71,
            WorkflowSave {
                id: None,
                expected_revision: None,
                workflow: Some(form()),
            },
        ))
        .await?
        .into_inner();
    assert_eq!(
        workflows
            .list_workflows(auth(72, WorkflowPageQuery::default()))
            .await?
            .into_inner()
            .items[0]
            .workflow
            .as_ref()
            .unwrap()
            .reviewer_ids,
        Vec::<i64>::new()
    );
    assert!(
        workflows
            .list_workflows(auth(74, WorkflowPageQuery::default()))
            .await?
            .into_inner()
            .items
            .is_empty()
    );

    let submit = || ApplicationSubmit {
        workflow_id: created.id,
        statement: "필요한 사유".into(),
    };
    assert_eq!(
        workflows
            .submit_application(auth(74, submit()))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    let app = workflows
        .submit_application(auth(72, submit()))
        .await?
        .into_inner();
    assert_eq!(app.workflow_revision, 1);
    assert_eq!(
        workflows
            .submit_application(auth(72, submit()))
            .await
            .unwrap_err()
            .code(),
        Code::Aborted
    );
    assert_eq!(
        workflows
            .get_own_application(auth(74, WorkflowTarget { id: app.id }))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );

    let workflow_target = || WorkflowHistoryQuery {
        id: created.id,
        before: None,
    };
    assert_eq!(
        workflows
            .list_review_applications(auth(74, workflow_target()))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    assert_eq!(
        workflows
            .list_review_applications(auth(71, workflow_target()))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        workflows
            .list_review_applications(auth(73, workflow_target()))
            .await?
            .into_inner()
            .items
            .len(),
        1
    );

    let approve = || ApplicationDecision {
        id: app.id,
        expected_revision: Some(1),
        decision: "APPROVED".into(),
        reason: " 확인 완료 ".into(),
    };
    let (first, second) = tokio::join!(
        workflows.decide_application(auth(73, approve())),
        workflows.cancel_application(auth(
            72,
            ApplicationDecision {
                id: app.id,
                expected_revision: Some(1),
                ..Default::default()
            }
        ))
    );
    let states = [first, second];
    assert_eq!(states.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        states
            .iter()
            .find_map(|result| result.as_ref().err())
            .unwrap()
            .code(),
        Code::Aborted
    );
    let history = || WorkflowHistoryQuery {
        id: app.id,
        before: None,
    };
    let saved = workflows
        .list_own_application_history(auth(72, history()))
        .await?
        .into_inner()
        .items;
    assert_eq!(
        saved.iter().map(|entry| entry.revision).collect::<Vec<_>>(),
        vec![2, 1]
    );
    assert_eq!(saved[1].status, "PENDING");

    let mut amended = form();
    amended.reviewer_ids = vec![74];
    workflows
        .save_workflow(auth(
            71,
            WorkflowSave {
                id: Some(created.id),
                expected_revision: Some(1),
                workflow: Some(amended),
            },
        ))
        .await?;
    assert_eq!(
        workflows
            .list_review_application_history(auth(73, history()))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    assert_eq!(
        workflows
            .list_review_application_history(auth(74, history()))
            .await?
            .into_inner()
            .items,
        saved
    );
    assert_eq!(
        workflows
            .get_own_application(auth(72, WorkflowTarget { id: app.id }))
            .await?
            .into_inner()
            .workflow_revision,
        1
    );
    assert_eq!(
        workflows
            .list_workflow_history(auth(71, workflow_target()))
            .await?
            .into_inner()
            .items
            .len(),
        2
    );
    let audit_count:i64=sqlx::query_scalar("SELECT count(*) FROM audit_logs WHERE action IN ('applications.decided','applications.cancelled')")
        .fetch_one(&pool).await?;
    assert_eq!(audit_count, 1);
    Ok(())
}
