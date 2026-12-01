//! 로그인의 세션 발급·만료와 계정 잠금, 로그아웃 및 감사 실패 시 롤백을 검증한다.

use super::*;
use sqlx::PgPool;
use tonic::Code;

// 실제 배포 계정과 독립적인 Argon2id 테스트 벡터다.
const PASSWORD: &str = "fixture-password";
const PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$dGVzdC1vbmx5LXNiZS1zYWx0$CCCk2yzsTk8KCRyOp9Rumqw8pDcANna1wX+/mhSE/fI";

/// 알려진 비밀번호를 가진 계정과 자격 증명을 테스트 DB에 준비하고 로그인 핸들러를 반환한다.
async fn fixture(pool: &PgPool) -> anyhow::Result<AuthenticationHandler> {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO users (name, account_type, status) VALUES ('인증 테스트', 'TEACHER', 'ACTIVE') RETURNING id",
    )
    .fetch_one(pool).await?;
    sqlx::query("INSERT INTO user_credentials (user_id, login_id, password_hash) VALUES ($1, 'teacher', $2)")
        .bind(id).bind(PHC).execute(pool).await?;
    Ok(AuthenticationHandler::new(
        Database::from_pool(pool.clone()),
        password_hash_slots(),
    ))
}

/// 로그인 ID와 비밀번호를 핸들러의 요청 메시지로 감싼다.
fn login(login_id: &str, password: &str) -> Request<LoginRequest> {
    Request::new(LoginRequest {
        login_id: login_id.into(),
        password: password.into(),
    })
}

/// 로그아웃할 세션 토큰을 인증 헤더에 담은 요청을 만든다.
fn logout(token: &str) -> Request<LogoutRequest> {
    let mut request = Request::new(LogoutRequest {});
    request
        .metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    request
}

/// 성공한 로그인이 만료 시각을 반환하고, 로그아웃 후 제시한 세션만 폐기되는지 검증한다.
#[sqlx::test(migrations = "./migrations")]
async fn login_issues_an_expiring_session_and_logout_revokes_only_that_token(
    pool: PgPool,
) -> anyhow::Result<()> {
    let handler = fixture(&pool).await?;
    let first = handler
        .login(login("teacher", PASSWORD))
        .await?
        .into_inner();
    let second = handler
        .login(login("teacher", PASSWORD))
        .await?
        .into_inner();
    assert_ne!(first.access_token, second.access_token);
    assert_eq!(first.access_token.len(), 43);
    let digest = Sha256::digest(first.access_token.as_bytes());
    let (expiry, hours): (i64, i32) = sqlx::query_as(
        "SELECT floor(extract(epoch FROM expires_at))::bigint,
                (extract(epoch FROM expires_at - created_at) / 3600)::integer
         FROM user_sessions WHERE token_hash = $1 AND revoked_at IS NULL",
    )
    .bind(&digest[..])
    .fetch_one(&pool)
    .await?;
    assert_eq!(expiry, first.expires_at_unix_seconds);
    assert_eq!(hours, SESSION_HOURS);
    let request_id = Uuid::new_v4();
    let mut request = logout(&first.access_token);
    request
        .metadata_mut()
        .insert("x-request-id", request_id.to_string().parse()?);
    handler.logout(request).await?;
    assert_eq!(
        handler
            .logout(logout(&first.access_token))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    let active: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_sessions WHERE revoked_at IS NULL")
            .fetch_one(&pool)
            .await?;
    assert_eq!(active, 1);
    let (actor, target, data): (i64, String, Option<serde_json::Value>) = sqlx::query_as(
        "SELECT actor_user_id, resource_id, data FROM audit_logs
         WHERE request_id = $1 AND event_type = 'LOGOUT' AND result = 'SUCCESS'",
    )
    .bind(request_id.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(target, actor.to_string());
    assert_eq!(data, None);
    Ok(())
}

/// 실패 횟수 임계값에서 계정이 잠기고 잠금이 만료된 후 다시 로그인할 수 있는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn failed_logins_lock_the_account_until_expiry(pool: PgPool) -> anyhow::Result<()> {
    let handler = fixture(&pool).await?;
    for _ in 0..FAILURE_LIMIT {
        let denied = handler
            .login(login("teacher", "incorrect"))
            .await
            .unwrap_err();
        assert_eq!(denied.code(), Code::Unauthenticated);
    }
    // 계정 존재 여부, 현재 잠금 여부, 비밀번호 일치 여부는 외부의 같은 응답으로 보인다.
    let locked = handler.login(login("teacher", PASSWORD)).await.unwrap_err();
    let unknown = handler.login(login("missing", PASSWORD)).await.unwrap_err();
    assert_eq!(unknown.code(), locked.code());
    assert_eq!(unknown.message(), locked.message());
    let failures: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE event_type = 'LOGIN' AND result = 'DENIED' AND actor_user_id IS NULL",
    )
    .fetch_one(&pool).await?;
    assert_eq!(failures, i64::from(FAILURE_LIMIT) + 2);
    let mut school_client = login("teacher", PASSWORD);
    school_client
        .metadata_mut()
        .insert("x-login-source", "192.0.2.7".parse()?);
    handler.login(school_client).await?;
    sqlx::query("UPDATE account_login_failures SET expires_at = now() - interval '1 second'")
        .execute(&pool)
        .await?;
    handler.login(login("teacher", PASSWORD)).await?;
    let attempts: i64 = sqlx::query_scalar("SELECT failed_attempts FROM user_credentials")
        .fetch_one(&pool)
        .await?;
    assert_eq!(attempts, 0);
    Ok(())
}

/// 정지 계정과 비밀번호 변경이 필요한 계정에는 유효한 비밀번호로도 세션이 발급되지 않는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn stopped_accounts_and_required_password_changes_cannot_issue_sessions(
    pool: PgPool,
) -> anyhow::Result<()> {
    let handler = fixture(&pool).await?;
    sqlx::query("UPDATE user_credentials SET must_change_password = TRUE")
        .execute(&pool)
        .await?;
    assert_eq!(
        handler
            .login(login("teacher", PASSWORD))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    sqlx::query("UPDATE user_credentials SET must_change_password = FALSE")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE users SET status = 'STOPPED'")
        .execute(&pool)
        .await?;
    assert_eq!(
        handler
            .login(login("teacher", PASSWORD))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM user_sessions")
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 0);
    Ok(())
}

/// 감사 기록을 의도적으로 실패시켜 세션 발급·폐기 결과가 함께 롤백되는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn audit_failure_rolls_back_session_changes(pool: PgPool) -> anyhow::Result<()> {
    let handler = fixture(&pool).await?;
    let first = handler
        .login(login("teacher", PASSWORD))
        .await?
        .into_inner();
    // 감사 쓰기 실패를 만들면 로그인 발급과 로그아웃 폐기 모두 원자적으로 취소되어야 한다.
    sqlx::query("ALTER TABLE audit_logs ADD CONSTRAINT reject_auth_events CHECK (event_type NOT IN ('LOGIN','LOGOUT')) NOT VALID")
        .execute(&pool).await?;
    assert_eq!(
        handler
            .login(login("teacher", PASSWORD))
            .await
            .unwrap_err()
            .code(),
        Code::Internal
    );
    assert_eq!(
        handler
            .logout(logout(&first.access_token))
            .await
            .unwrap_err()
            .code(),
        Code::Internal
    );
    let (total, revoked): (i64, i64) =
        sqlx::query_as("SELECT count(*), count(revoked_at) FROM user_sessions")
            .fetch_one(&pool)
            .await?;
    assert_eq!((total, revoked), (1, 0));
    Ok(())
}

/// 로그인 세션은 계정별 상한을 유지하며 폐기·만료된 행은 유지보수로 제거된다.
#[sqlx::test(migrations = "./migrations")]
async fn session_budget_and_pruning(pool: PgPool) -> anyhow::Result<()> {
    let _handler = fixture(&pool).await?;
    let uid: i64 = sqlx::query_scalar("SELECT user_id FROM user_credentials")
        .fetch_one(&pool)
        .await?;
    let mut tx = pool.begin().await?;
    for _ in 0..11 {
        issue_session(&mut tx, uid).await?;
    }
    tx.commit().await?;
    let total: i64 =
        sqlx::query_scalar("SELECT count(*) FROM user_sessions WHERE revoked_at IS NULL")
            .fetch_one(&pool)
            .await?;
    assert_eq!(total, 10);
    crate::account_directory::prune_expired(&pool).await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM user_sessions")
        .fetch_one(&pool)
        .await?;
    assert_eq!(total, 10);
    Ok(())
}
