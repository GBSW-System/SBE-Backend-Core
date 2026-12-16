//! 실제 DB에서 서비스 의존 관계, 자격 증명의 소유 범위·회수, 감사 실패 시 롤백을 검증한다.

use super::*;
use sqlx::PgPool;
use tonic::Code;

const ADMIN: &str = "registry-admin-test";

/// 테스트 메시지에 지정한 세션 또는 서비스 토큰을 넣어 gRPC 요청을 만든다.
fn request<T>(message: T, token: &str) -> Request<T> {
    let mut req = Request::new(message);
    req.metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    req
}

/// 테스트 관리자 토큰으로 지정한 코드와 필수 의존 서비스의 등록 요청을 만든다.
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

/// 서비스 ID, 활성화 여부, 예상 버전을 담은 관리자 상태 변경 요청을 만든다.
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

/// 지정한 서비스와 권한 범위로 계정을 발급하는 관리자 요청을 만든다.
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

/// 필수 의존 서비스의 상태와 생명주기 버전이 충돌하는 상태 변경을 막는지 확인한다.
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

/// 서비스 토큰이 소유 서비스에만 접근하며 자격 증명 회수 후 기존 요청이 거절되는지 확인한다.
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
    assert_eq!(
        service
            .issue_service_account(issue(id, &["reports.generate"]))
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    sqlx::query(
        "INSERT INTO permissions(code,name,is_system)
         VALUES ('service-account.reports.generate','Generate reports',TRUE)",
    )
    .execute(&pool)
    .await?;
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
        .issue_service_account(issue(
            id,
            &["configuration.read", "jobs.schedule", "reports.generate"],
        ))
        .await?
        .into_inner();
    let mut connection = pool.acquire().await?;
    let authorized_service = require_service(
        &mut connection,
        &Sha256::digest(credential.access_token.as_bytes()).into(),
        "reports.generate",
    )
    .await?;
    assert_eq!(authorized_service, id);
    drop(connection);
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

/// 관리 권한이 없거나 감사 기록 저장에 실패한 등록 요청이 서비스 데이터를 남기지 않는지 확인한다.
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

/// 범위 축소와 동시에 들어온 계정 요청은 잠금 대기 후 새 범위로 다시 판정한다.
#[sqlx::test(migrations = "./migrations", fixtures("registry"))]
async fn service_scope_change_applies_to_waiting_request(pool: PgPool) -> anyhow::Result<()> {
    use std::time::Duration;
    let api = SchoolServices::new(Database::from_pool(pool.clone()));
    let service_id = api
        .register_service(register("scope-check", vec![]))
        .await?
        .into_inner()
        .id;
    api.set_service_status(status(service_id, true, 1)).await?;
    let account = api
        .issue_service_account(issue(service_id, &["configuration.read", "jobs.schedule"]))
        .await?
        .into_inner();
    let mut admin = pool.begin().await?;
    let pid: i32 =
        sqlx::query_scalar("SELECT pg_backend_pid() FROM service_accounts WHERE id=$1 FOR UPDATE")
            .bind(account.account_id)
            .fetch_one(&mut *admin)
            .await?;
    let read = api.get_own_configuration(request((), &account.access_token));
    let commit = async {
        tokio::time::timeout(Duration::from_secs(8),async {
            loop {
                let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted AND $1=ANY(pg_blocking_pids(pid)))").bind(pid).fetch_one(&mut *admin).await?;
                if waiting {break;}
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<_,sqlx::Error>(())
        }).await??;
        sqlx::query("DELETE FROM service_account_permissions g USING permissions p WHERE g.service_account_id=$1 AND g.permission_id=p.id AND p.code='service-account.configuration.read'").bind(account.account_id).execute(&mut *admin).await?;
        sqlx::query(
            "UPDATE service_accounts SET credential_revision=credential_revision+1 WHERE id=$1",
        )
        .bind(account.account_id)
        .execute(&mut *admin)
        .await?;
        admin.commit().await?;
        anyhow::Ok(())
    };
    let (committed, result) = tokio::join!(commit, read);
    committed?;
    assert_eq!(result.unwrap_err().code(), Code::PermissionDenied);
    let hash: [u8; 32] = Sha256::digest(account.access_token.as_bytes()).into();
    let mut tx = pool.begin().await?;
    assert_eq!(
        require_service_account(&mut tx, &hash, "jobs.schedule")
            .await?
            .account_id,
        account.account_id
    );
    Ok(())
}
