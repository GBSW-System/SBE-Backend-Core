//! 로컬 게이트웨이만 호출하는 최초 관리자 생성. 성공한 생성은 누적 2회까지만 허용하며 횟수는 DB에 기록한다.

use super::credentials::{hash_password, hash_slot};
use super::*;
use zeroize::Zeroizing;

/// 이 RPC로 만들 수 있는 계정의 최대 누적 개수다. 마이그레이션의 CHECK 제약과 같은 값을 쓴다.
const MAX_USES: i32 = 2;

/// 한도를 모두 쓴 뒤의 요청을 일반 권한 거부와 같은 상태로 막는다.
fn exhausted() -> Status {
    Status::permission_denied("최초 계정 생성 한도를 모두 사용했습니다.")
}

/// 입력을 검증하고 한도를 한 칸 소비한 뒤 활성 계정, 로그인 정보, 시스템 권한 전체를 한 트랜잭션으로 만든다.
/// 로그인 ID 중복처럼 도중에 실패하면 전체가 롤백되어 횟수도 소비되지 않는다.
pub(super) async fn create_bootstrap_account(
    d: &AccountDirectory,
    req: Request<BootstrapAccountRequest>,
) -> Result<Response<BootstrapAccountResult>, Status> {
    let rid = telemetry::request_id(req.metadata());
    let q = req.into_inner();
    let password = Zeroizing::new(q.password);
    let account_type = if q.account_type.is_empty() {
        "OTHER"
    } else {
        q.account_type.as_str()
    };
    if !valid_text(&q.login_id, 100)
        || !valid_text(&q.name, 100)
        || !matches!(account_type, "STUDENT" | "TEACHER" | "OTHER" | "OFFICIAL")
    {
        return Err(invalid());
    }
    // 한도가 찬 뒤에는 비용이 큰 해시 계산 없이 바로 거절한다. 확정 판정은 아래 트랜잭션에서 한다.
    let used: i32 = sqlx::query_scalar("SELECT used FROM bootstrap_account_quota")
        .fetch_one(d.db.pool())
        .await
        .map_err(db_err)?;
    if used >= MAX_USES {
        return Err(exhausted());
    }
    let encoded = hash_password(hash_slot(d)?, password, None).await?;

    let mut tx = d.db.pool().begin().await.map_err(db_err)?;
    // 행 잠금이 동시 요청을 직렬화하므로 둘 이상이 마지막 한 칸을 얻을 수 없다.
    let used: i32 = sqlx::query_scalar(
        "UPDATE bootstrap_account_quota SET used=used+1 WHERE used<$1 RETURNING used",
    )
    .bind(MAX_USES)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(exhausted)?;
    let user_id: i64 = sqlx::query_scalar(
        "INSERT INTO users(name,account_type,status) VALUES($1,$2::text::users_account_type,'ACTIVE') RETURNING id",
    )
    .bind(&q.name)
    .bind(account_type)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    sqlx::query("INSERT INTO user_credentials(user_id,login_id,password_hash) VALUES($1,$2,$3)")
        .bind(user_id)
        .bind(&q.login_id)
        .bind(encoded)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    // 만료 없는 직접 허용으로 모든 활성 시스템 권한을 부여해 이후 권한 관리를 이 계정이 이어받게 한다.
    let granted: Vec<String> = sqlx::query_scalar(
        "WITH g AS (INSERT INTO user_permissions(user_id,permission_id)
            SELECT $1,id FROM permissions WHERE is_system AND is_active AND service_id IS NULL RETURNING permission_id)
         SELECT p.code FROM g JOIN permissions p ON p.id=g.permission_id ORDER BY p.code",
    )
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    let remaining = MAX_USES - used;
    let data = serde_json::json!({"remainingUses":remaining,"permissions":granted});
    sqlx::query("INSERT INTO user_history(user_id,event_type,data) VALUES($1,'CREATED',$2)")
        .bind(user_id)
        .bind(&data)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    sqlx::query("INSERT INTO audit_logs(request_id,actor_type,event_type,action,resource_type,resource_id,result,severity,data)
        VALUES($1,'ANONYMOUS','ADMINISTRATIVE','account.bootstrap_created','user',$2,'SUCCESS','WARNING',$3)")
        .bind(rid.to_string())
        .bind(user_id.to_string())
        .bind(data)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    Ok(Response::new(BootstrapAccountResult {
        user_id,
        remaining_uses: remaining,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use account_directory_server::AccountDirectory as DirectoryRpc;
    use sqlx::PgPool;
    use tonic::Code;

    /// 지정한 로그인 ID로 계정 생성 요청을 만들고 계정 유형은 기본값에 맡긴다.
    fn create(login: &str) -> Request<BootstrapAccountRequest> {
        Request::new(BootstrapAccountRequest {
            login_id: login.into(),
            password: "classroom-testing-passphrase".into(),
            name: "최초 관리자".into(),
            account_type: String::new(),
        })
    }
    /// 마이그레이션이 적용된 테스트 DB 위에 계정 디렉터리를 만든다.
    fn directory(pool: &PgPool) -> AccountDirectory {
        AccountDirectory::new(
            Database::from_pool(pool.clone()),
            crate::authentication::password_hash_slots(),
        )
    }
    /// 지금까지 소비된 생성 횟수를 읽는다.
    async fn used(pool: &PgPool) -> anyhow::Result<i32> {
        Ok(
            sqlx::query_scalar("SELECT used FROM bootstrap_account_quota")
                .fetch_one(pool)
                .await?,
        )
    }

    /// 두 계정은 모든 시스템 권한과 로그인 정보를 갖고 만들어지며 세 번째 요청은 거절되는지 확인한다.
    #[sqlx::test(migrations = "./migrations")]
    async fn creates_exactly_two_administrators(pool: PgPool) -> anyhow::Result<()> {
        let d = directory(&pool);
        let first = d
            .create_bootstrap_account(create("root-one"))
            .await?
            .into_inner();
        assert_eq!(first.remaining_uses, 1);
        let second = d
            .create_bootstrap_account(create("root-two"))
            .await?
            .into_inner();
        assert_eq!(second.remaining_uses, 0);
        assert_eq!(
            d.create_bootstrap_account(create("root-three"))
                .await
                .unwrap_err()
                .code(),
            Code::PermissionDenied
        );
        assert_eq!(used(&pool).await?, 2);
        let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
            .fetch_one(&pool)
            .await?;
        assert_eq!(users, 2);

        let encoded: String = sqlx::query_scalar(
            "SELECT password_hash FROM user_credentials WHERE login_id='root-one'",
        )
        .fetch_one(&pool)
        .await?;
        assert!(crate::authentication::verify(
            b"classroom-testing-passphrase",
            &encoded
        ));
        let (system, granted): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM permissions WHERE is_system AND is_active AND service_id IS NULL),
                    (SELECT count(*) FROM user_permissions WHERE user_id=$1 AND effect='ALLOW' AND expires_at IS NULL)",
        )
        .bind(first.user_id)
        .fetch_one(&pool)
        .await?;
        assert!(system > 0 && system == granted);
        let mut conn = pool.acquire().await?;
        assert!(capability(&mut conn, first.user_id, ACCESS).await?);
        let status: String = sqlx::query_scalar("SELECT status::text FROM users WHERE id=$1")
            .bind(first.user_id)
            .fetch_one(&mut *conn)
            .await?;
        assert_eq!(status, "ACTIVE");
        Ok(())
    }

    /// 잘못된 입력과 중복 로그인 ID는 계정을 남기지 않고 횟수도 소비하지 않는지 확인한다.
    #[sqlx::test(migrations = "./migrations")]
    async fn rejected_requests_do_not_spend_a_use(pool: PgPool) -> anyhow::Result<()> {
        let d = directory(&pool);
        let mut short = create("short-password");
        short.get_mut().password = "too-short".into();
        let mut kind = create("bad-type");
        kind.get_mut().account_type = "ADMIN".into();
        let mut blank = create(" ");
        blank.get_mut().name = "이름".into();
        for req in [short, kind, blank] {
            assert_eq!(
                d.create_bootstrap_account(req).await.unwrap_err().code(),
                Code::InvalidArgument
            );
        }
        d.create_bootstrap_account(create("same-login")).await?;
        assert_eq!(
            d.create_bootstrap_account(create("same-login"))
                .await
                .unwrap_err()
                .code(),
            Code::AlreadyExists
        );
        assert_eq!(used(&pool).await?, 1);
        let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
            .fetch_one(&pool)
            .await?;
        assert_eq!(users, 1);
        d.create_bootstrap_account(create("other-login")).await?;
        assert_eq!(used(&pool).await?, 2);
        Ok(())
    }

    /// 동시에 여러 요청이 들어와도 성공은 정확히 두 번뿐인지 확인한다.
    #[sqlx::test(migrations = "./migrations")]
    async fn concurrent_requests_cannot_exceed_the_limit(pool: PgPool) -> anyhow::Result<()> {
        let d = std::sync::Arc::new(directory(&pool));
        let mut tasks = Vec::new();
        for n in 0..5 {
            let d = d.clone();
            tasks.push(tokio::spawn(async move {
                d.create_bootstrap_account(create(&format!("racer-{n}")))
                    .await
                    .map(|_| ())
            }));
        }
        let mut ok = 0;
        for task in tasks {
            match task.await? {
                Ok(()) => ok += 1,
                Err(status) => assert!(
                    matches!(
                        status.code(),
                        Code::PermissionDenied | Code::ResourceExhausted
                    ),
                    "{status:?}"
                ),
            }
        }
        assert_eq!(ok, 2);
        assert_eq!(used(&pool).await?, 2);
        Ok(())
    }
}
