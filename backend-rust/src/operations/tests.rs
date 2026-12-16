//! 격리된 운영 데이터로 서비스 카탈로그 변경, 작업 재처리, 감사와 서비스 인증의 경계를 확인한다.

use super::*;
use sqlx::PgPool;
use tonic::Code;

/// 요청 본문에 테스트용 호출자의 인증 메타데이터를 붙인다.
fn request<T>(input: T, token: &str) -> Request<T> {
    let mut req = Request::new(input);
    req.metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    req
}
/// 운영 테스트의 관리자 세션으로 호출할 gRPC 요청을 만든다.
fn admin<T>(input: T) -> Request<T> {
    request(input, "ops-test")
}
/// 대상 서비스를 식별하는 단일 ID 요청을 구성한다.
fn key(id: i64) -> ServiceKey {
    ServiceKey { service_id: id }
}

/// 의존성 교체, 설정 스키마·플래그, 점검 상태와 계정 토큰 교체가 권한·리비전 제약을 지키는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("ops"))]
async fn dependencies_schema_flags_windows_and_rotation(pool: PgPool) -> anyhow::Result<()> {
    let ops = Operations::new(Database::from_pool(pool.clone()));
    let deps = |id, dep| {
        admin(DependencyChange {
            service_id: id,
            expected_revision: Some(0),
            required_service_ids: vec![dep],
        })
    };
    assert_eq!(
        ops.set_dependencies(deps(91, 93)).await.unwrap_err().code(),
        Code::FailedPrecondition
    );
    let rev = ops
        .set_dependencies(deps(91, 92))
        .await?
        .into_inner()
        .revision;
    assert_eq!(rev, 1);
    assert_eq!(
        ops.set_dependencies(deps(92, 91)).await.unwrap_err().code(),
        Code::FailedPrecondition
    );
    assert_eq!(
        ops.set_dependencies(deps(91, 92)).await.unwrap_err().code(),
        Code::Aborted
    );
    assert!(
        ops.get_readiness(admin(key(91)))
            .await?
            .into_inner()
            .catalog_ready
    );
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let window = ops
        .schedule_maintenance(admin(MaintenanceRequest {
            service_id: 91,
            start_at: Some(now - 1),
            end_at: Some(now + 120),
            reason: "점검".into(),
        }))
        .await?
        .into_inner()
        .id;
    assert!(
        ops.get_readiness(admin(key(91)))
            .await?
            .into_inner()
            .under_maintenance
    );
    ops.change_maintenance(admin(MaintenanceState {
        service_id: 91,
        window_id: window,
        expected_revision: Some(1),
        status: "CANCELLED".into(),
    }))
    .await?;
    assert!(
        ops.get_readiness(admin(key(91)))
            .await?
            .into_inner()
            .catalog_ready
    );

    let schema = |s: &str| {
        admin(SchemaChange {
            service_id: 91,
            expected_revision: Some(0),
            schema_json: Some(s.into()),
        })
    };
    assert_eq!(
        ops.set_schema(schema(r#"{"type":"object","pattern":"ignore-me"}"#))
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    ops.set_schema(schema(
        r#"{"type":"object","properties":{"max":{"type":"integer"}},"additionalProperties":false}"#,
    ))
    .await?;
    for (config, valid) in [
        (r#"{"max":2}"#, true),
        (r#"{"max":2.5}"#, false),
        (r#"{"other":1}"#, false),
        ("[]", false),
    ] {
        assert_eq!(
            ops.validate_configuration(admin(ValidationRequest {
                service_id: 91,
                configuration_json: config.into()
            }))
            .await?
            .into_inner()
            .valid,
            valid
        );
    }
    let err = sqlx::query("UPDATE services SET configuration='{\"max\":false}' WHERE id=91")
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(
        err.as_database_error().and_then(|e| e.constraint()),
        Some("chk_service_config_schema")
    );
    let flag = FlagChange {
        service_id: 91,
        code: "rollout".into(),
        name: "새 기능".into(),
        enabled: Some(true),
        expected_revision: Some(0),
    };
    ops.set_flag(admin(flag.clone())).await?;
    assert_eq!(
        ops.set_flag(admin(flag)).await.unwrap_err().code(),
        Code::Aborted
    );
    let own = ServicePageRequest {
        service_id: 0,
        before_id: None,
    };
    assert_eq!(
        ops.list_flags(request(own, "ops-base"))
            .await?
            .into_inner()
            .features
            .len(),
        1
    );
    let list = ops
        .list_accounts(admin(ServicePageRequest {
            service_id: 91,
            before_id: None,
        }))
        .await?
        .into_inner();
    assert_eq!(
        list.accounts[0].scopes,
        vec!["configuration.read", "events.consume"]
    );
    let rotated = ops
        .rotate_account(admin(RotationRequest {
            service_id: 91,
            account_id: 91,
            expected_revision: Some(1),
        }))
        .await?
        .into_inner();
    assert_eq!(rotated.revision, 2);
    let own = ServicePageRequest {
        service_id: 0,
        before_id: None,
    };
    assert_eq!(
        ops.list_flags(request(own, "ops-base"))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    ops.list_flags(request(own, &rotated.access_token)).await?;
    sqlx::query(
        "INSERT INTO permissions(code,name,is_system)
         VALUES ('service-account.exports.read','Read exports',TRUE)",
    )
    .execute(&pool)
    .await?;
    let change = AccountScopeChange {
        service_id: 91,
        account_id: 91,
        expected_revision: Some(2),
        scopes: vec!["events.consume".into(), "exports.read".into()],
    };
    assert_eq!(
        ops.set_account_scopes(admin(change))
            .await?
            .into_inner()
            .revision,
        3
    );
    let list = ops
        .list_accounts(admin(ServicePageRequest {
            service_id: 91,
            before_id: None,
        }))
        .await?
        .into_inner();
    assert_eq!(list.accounts[0].scopes, ["events.consume", "exports.read"]);
    assert_eq!(
        ops.list_flags(request(own, &rotated.access_token))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    Ok(())
}

/// 서비스 소유 범위와 같은 실패에 대한 재처리 멱등성을 검사하고 일반 감사와 개인정보 접근 감사의 권한을 구분한다.
#[sqlx::test(migrations = "./migrations", fixtures("ops"))]
async fn jobs_redrive_is_scoped_and_idempotent_and_audit_is_separate(
    pool: PgPool,
) -> anyhow::Result<()> {
    let ops = Operations::new(Database::from_pool(pool.clone()));
    let job:i64=sqlx::query_scalar("INSERT INTO jobs(service_id,job_type,payload,schedule_key,status,attempts,last_error) VALUES(91,'service.task','{}','demo','DEAD_LETTER',3,'private diagnostic') RETURNING id").fetch_one(&pool).await?;
    sqlx::query("INSERT INTO job_attempts(job_id,attempt_number,status,error_code,error_message) VALUES($1,3,'FAILED','WORKER_RETRY','private')").bind(job).execute(&pool).await?;
    let own = |who| {
        request(
            JobQuery {
                service_id: None,
                status: Some("DEAD_LETTER".into()),
                before_id: None,
            },
            who,
        )
    };
    assert_eq!(
        ops.list_jobs(own("ops-base")).await?.into_inner().jobs[0]
            .error_code
            .as_deref(),
        Some("OTHER")
    );
    assert!(
        ops.list_jobs(own("ops-sub"))
            .await?
            .into_inner()
            .jobs
            .is_empty()
    );
    let query = AttemptQuery {
        service_id: None,
        job_id: job,
        before_id: None,
    };
    assert_eq!(
        ops.list_attempts(request(query, "ops-sub"))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    assert_eq!(
        ops.list_attempts(request(query, "ops-base"))
            .await?
            .into_inner()
            .attempts[0]
            .error_code
            .as_deref(),
        Some("WORKER_RETRY")
    );
    let retry = || {
        admin(RedriveRequest {
            service_id: 91,
            job_id: job,
            expected_attempts: Some(3),
        })
    };
    let (l, r) = tokio::join!(ops.redrive_job(retry()), ops.redrive_job(retry()));
    l?;
    r?;
    let (state, attempts, budget): (String, i64, i64) =
        sqlx::query_as("SELECT status::text,attempts,max_attempts FROM jobs WHERE id=$1")
            .bind(job)
            .fetch_one(&pool)
            .await?;
    assert_eq!((state.as_str(), attempts, budget), ("PENDING", 3, 6));
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_logs WHERE action='job.redriven'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(count, 1);
    sqlx::query("INSERT INTO audit_logs(actor_type,event_type,action,resource_type,resource_id,result) VALUES('USER','ACCESS','profile.read','private_profile','91','SUCCESS')").execute(&pool).await?;
    assert_eq!(
        ops.search_audit(request(
            AuditQuery {
                privacy: true,
                ..Default::default()
            },
            "auditor-test"
        ))
        .await
        .unwrap_err()
        .code(),
        Code::PermissionDenied
    );
    let general = ops
        .search_audit(request(AuditQuery::default(), "auditor-test"))
        .await?
        .into_inner();
    assert!(general.entries.iter().all(|r| r.action != "profile.read"));
    let private = ops
        .search_audit(admin(AuditQuery {
            privacy: true,
            target_user_id: Some(91),
            ..Default::default()
        }))
        .await?
        .into_inner();
    assert_eq!(private.entries.len(), 1);
    sqlx::query("INSERT INTO audit_logs(actor_type,event_type,action,resource_type,resource_id,result,data) VALUES
       ('USER','EDIT','private_profile.updated','private_profile','91','SUCCESS','{}'),
       ('USER','ACCESS','delegation.used','timetable.self','27','SUCCESS','{}'),
       ('ANONYMOUS','LOGIN','auth.login','user','91','DENIED','{}'),
       ('USER','ADMINISTRATIVE','role.permission_added','role','5','SUCCESS','{\"permissionId\":11}'),
       ('USER','ADMINISTRATIVE','service.account_rotated','service','7','SUCCESS','{\"accountId\":22}')")
        .execute(&pool).await?;
    let general = ops
        .search_audit(request(AuditQuery::default(), "auditor-test"))
        .await?
        .into_inner();
    assert!(
        general
            .entries
            .iter()
            .all(|r| r.action != "private_profile.updated")
    );
    for action in ["delegation.used", "auth.login"] {
        assert!(
            general
                .entries
                .iter()
                .any(|r| r.action == action && r.resource_id.is_none())
        );
    }
    assert!(general.entries.iter().any(|r| r.permission_id == Some(11)));
    assert!(
        general
            .entries
            .iter()
            .any(|r| r.target_service_account_id == Some(22))
    );
    let private = ops
        .search_audit(admin(AuditQuery {
            privacy: true,
            ..Default::default()
        }))
        .await?
        .into_inner();
    assert!(
        private.entries.iter().any(
            |r| r.action == "private_profile.updated" && r.resource_id.as_deref() == Some("91")
        )
    );
    assert!(
        private
            .entries
            .iter()
            .any(|r| r.action == "delegation.used" && r.resource_id.as_deref() == Some("27"))
    );

    assert_eq!(
        ops.get_metrics(admin(())).await?.into_inner().waiting_jobs,
        1
    );
    Ok(())
}

/// 배정 열람 권한을 회수해도 당시 발급과 사용 기록의 개인정보 분류 및 일반 감사 마스킹을 유지한다.
#[sqlx::test(migrations = "./migrations", fixtures("ops"))]
async fn delegation_audit_preserves_classification_after_revocation(
    pool: PgPool,
) -> anyhow::Result<()> {
    let ops = Operations::new(Database::from_pool(pool.clone()));
    sqlx::raw_sql(
        "INSERT INTO audit_logs(actor_type,event_type,action,resource_type,resource_id,result) VALUES
            ('USER','ACCESS','delegation.issued','academic.placements.self',NULL,'SUCCESS'),
            ('SERVICE','ACCESS','delegation.used','academic.placements.self','41','SUCCESS'),
            ('SERVICE','ACCESS','delegation.used','oj.self',NULL,'SUCCESS');
         UPDATE permissions SET delegation_self_placements=false, delegation_enabled=false
         WHERE code='service-account.academic.placements.self';",
    )
    .execute(&pool)
    .await?;
    let general = ops
        .search_audit(request(AuditQuery::default(), "auditor-test"))
        .await?
        .into_inner();
    assert_eq!(general.entries.len(), 3);
    assert!(
        general
            .entries
            .iter()
            .all(|entry| entry.resource_id.is_none())
    );
    let privacy = ops
        .search_audit(admin(AuditQuery {
            privacy: true,
            ..Default::default()
        }))
        .await?
        .into_inner();
    assert_eq!(privacy.entries.len(), 2);
    assert!(
        privacy
            .entries
            .iter()
            .all(|entry| entry.resource_type.as_deref() == Some("academic.placements.self"))
    );
    assert_eq!(privacy.entries[0].resource_id.as_deref(), Some("41"));
    assert_eq!(privacy.entries[1].action, "delegation.issued");
    Ok(())
}

/// 자기 구독 조회가 서비스 토큰의 소유자와 범위에 따라 결과를 제한하는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("ops"))]
async fn own_subscriptions_derive_service_from_scoped_credential(
    pool: PgPool,
) -> anyhow::Result<()> {
    let ops = Operations::new(Database::from_pool(pool.clone()));
    sqlx::query("INSERT INTO event_subscriptions(service_id,event_type) VALUES(91,'academic.student.class_changed')").execute(&pool).await?;
    let own = ops
        .own_subscriptions(request((), "ops-base"))
        .await?
        .into_inner();
    assert_eq!(own.event_types, vec!["academic.student.class_changed"]);
    assert!(
        ops.own_subscriptions(request((), "ops-sub"))
            .await?
            .into_inner()
            .event_types
            .is_empty()
    );
    assert_eq!(
        ops.own_subscriptions(admin(())).await.unwrap_err().code(),
        Code::Unauthenticated
    );
    sqlx::query("DELETE FROM service_account_permissions g USING permissions p WHERE g.service_account_id=91 AND g.permission_id=p.id AND p.code='service-account.events.consume'").execute(&pool).await?;
    assert_eq!(
        ops.own_subscriptions(request((), "ops-base"))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    Ok(())
}
