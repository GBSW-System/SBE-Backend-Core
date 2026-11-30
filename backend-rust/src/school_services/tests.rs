use super::*;
use sqlx::PgPool;
use tonic::Code;

const ADMIN: &str = "registry-admin-test";

fn request<T>(message: T, token: &str) -> Request<T> {
    let mut req = Request::new(message);
    req.metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    req
}

fn register(code: &str, dependencies: Vec<i64>) -> Request<RegisterServiceRequest> {
    request(
        RegisterServiceRequest {
            code: code.to_owned(),
            name: code.to_owned(),
            required_service_ids: dependencies,
        },
        ADMIN,
    )
}

fn status(id: i64, active: bool, expected: i64) -> Request<SetServiceStatusRequest> {
    request(
        SetServiceStatusRequest {
            id,
            active: Some(active),
            expected_revision: Some(expected),
        },
        ADMIN,
    )
}

fn issue(id: i64, scopes: &[&str]) -> Request<IssueServiceAccountRequest> {
    request(
        IssueServiceAccountRequest {
            service_id: id,
            name: "test-worker".into(),
            scopes: scopes.iter().map(|x| x.to_string()).collect(),
        },
        ADMIN,
    )
}

#[sqlx::test(migrations = "./migrations", fixtures("registry"))]
async fn dependencies_and_revision_guard_competing_changes(pool: PgPool) -> anyhow::Result<()> {
    let service = SchoolServices::new(Database::from_pool(pool.clone()));
    let base = service
        .register_service(register("base", vec![]))
        .await?
        .into_inner();
    assert_eq!(base.status, "INACTIVE");
    assert_eq!(
        service
            .register_service(register("base", vec![]))
            .await
            .unwrap_err()
            .code(),
        Code::AlreadyExists
    );
    assert_eq!(
        service
            .register_service(register("missing", vec![999]))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    let app = service
        .register_service(register("dorm", vec![base.id]))
        .await?
        .into_inner();
    assert_eq!(app.required_service_ids, [base.id]);
    assert_eq!(
        service
            .set_service_status(status(app.id, true, 1))
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
    assert_eq!(
        service
            .set_service_status(status(base.id, true, 0))
            .await
            .unwrap_err()
            .code(),
        Code::Aborted
    );
    service.set_service_status(status(base.id, true, 1)).await?;
    // 의존 대상을 끄는 요청과 소비자를 켜는 요청이 경합하면 한 쪽만 적용한다.
    let (dependency, consumer) = tokio::join!(
        service.set_service_status(status(base.id, false, 2)),
        service.set_service_status(status(app.id, true, 1))
    );
    assert_ne!(dependency.is_ok(), consumer.is_ok());
    let fail = dependency.err().or_else(|| consumer.err()).unwrap();
    assert_eq!(fail.code(), Code::FailedPrecondition);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit_logs WHERE action='service.status_changed'"
        )
        .fetch_one(&pool)
        .await?,
        2
    );
    Ok(())
}

#[sqlx::test(migrations = "./migrations", fixtures("registry"))]
async fn issued_tokens_see_only_owner_and_lose_access_on_revocation(
    pool: PgPool,
) -> anyhow::Result<()> {
    let service = SchoolServices::new(Database::from_pool(pool.clone()));
    let id = service
        .register_service(register("dorm", vec![]))
        .await?
        .into_inner()
        .id;
    let other = service
        .register_service(register("meals", vec![]))
        .await?
        .into_inner()
        .id;
    assert_eq!(
        service
            .issue_service_account(issue(id, &["events.consume"]))
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
    service.set_service_status(status(id, true, 1)).await?;
    assert_eq!(
        service
            .issue_service_account(issue(id, &["*"]))
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    let events = service
        .issue_service_account(issue(id, &["events.consume"]))
        .await?
        .into_inner();
    assert_eq!(
        service
            .get_own_configuration(request((), &events.access_token))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    let credential = service
        .issue_service_account(issue(id, &["configuration.read", "jobs.schedule"]))
        .await?
        .into_inner();
    let digest: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM service_accounts WHERE id=$1")
        .bind(credential.account_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        digest,
        Sha256::digest(credential.access_token.as_bytes()).to_vec()
    );
    let own = service
        .get_own_configuration(request((), &credential.access_token))
        .await?
        .into_inner();
    assert_eq!((own.service_id, own.configuration_json), (id, None));
    assert_eq!(
        service
            .get_service(request(ServiceId { id }, &credential.access_token))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    assert_eq!(
        service
            .get_own_configuration(request((), ADMIN))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    let revoke = |service_id| {
        request(
            RevokeServiceAccountRequest {
                service_id,
                account_id: credential.account_id,
            },
            ADMIN,
        )
    };
    assert_eq!(
        service
            .revoke_service_account(revoke(other))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    service.set_service_status(status(id, false, 2)).await?;
    assert_eq!(
        service
            .get_own_configuration(request((), &credential.access_token))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    service.revoke_service_account(revoke(id)).await?;
    service.revoke_service_account(revoke(id)).await?;
    service.set_service_status(status(id, true, 3)).await?;
    assert_eq!(
        service
            .get_own_configuration(request((), &credential.access_token))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit_logs WHERE action='service.account_revoked'"
        )
        .fetch_one(&pool)
        .await?,
        1
    );
    Ok(())
}

#[sqlx::test(migrations = "./migrations", fixtures("registry"))]
async fn missing_management_grant_and_failed_audit_leave_no_service(
    pool: PgPool,
) -> anyhow::Result<()> {
    let service = SchoolServices::new(Database::from_pool(pool.clone()));
    sqlx::query("UPDATE user_permissions SET effect='DENY'")
        .execute(&pool)
        .await?;
    assert_eq!(
        service
            .register_service(register("denied", vec![]))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    sqlx::query("UPDATE user_permissions SET effect='ALLOW'")
        .execute(&pool)
        .await?;
    // 상태 변경과 감사 기록이 하나의 작업인지 DB 제약 위반으로 검증한다.
    sqlx::query("ALTER TABLE audit_logs ADD CONSTRAINT test_block_service_audit CHECK(action <> 'service.registered')").execute(&pool).await?;
    assert_eq!(
        service
            .register_service(register("rollback", vec![]))
            .await
            .unwrap_err()
            .code(),
        Code::Internal
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM services")
            .fetch_one(&pool)
            .await?,
        0
    );
    Ok(())
}
