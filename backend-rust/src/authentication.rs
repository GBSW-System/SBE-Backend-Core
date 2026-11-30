//! 로그인 시 비밀번호를 검증해 만료되는 세션을 발급하고, 로그아웃에서는 제시된 세션을 회수한다.

use crate::{
    database::Database,
    rpc::security::{
        LoginRequest, LoginResponse, LogoutRequest, authentication_server::Authentication,
    },
    security_support::bearer_hash,
    telemetry,
};
use argon2::{Argon2, Params, PasswordHash, PasswordVerifier};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{TryRng, rngs::SysRng};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Postgres, Transaction};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tonic::{Request, Response, Status};
use uuid::Uuid;
use zeroize::Zeroizing;

const FAILURE_LIMIT: i64 = 5;
const LOCK_MINUTES: i32 = 15;
const SESSION_HOURS: i32 = 8;
// 한 서버에서 로그인·가입·비밀번호 변경이 같은 Argon2 작업 한도를 공유한다.
/// 비밀번호 검증과 재설정이 함께 사용할 네 개의 Argon2 작업 슬롯을 만든다.
pub(crate) fn password_hash_slots() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(4))
}
// 등록되지 않은 아이디도 기본 비용의 Argon2id 연산을 거친다. 실제 계정에 쓰는 해시가 아니다.
const DUMMY_PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2JlLWR1bW15LXNhbHQ$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// PostgreSQL 세션 저장소와 비밀번호 해시 작업의 동시 실행 한도를 공유하는 인증 핸들러다.
pub struct AuthenticationHandler {
    db: Database,
    hash_slots: Arc<Semaphore>,
}

/// DB 접근 실패, 해시 슬롯 부족과 내부 처리 실패를 구분해 로그인 RPC 상태로 전달한다.
#[derive(thiserror::Error, Debug)]
enum LoginError {
    #[error("인증 데이터베이스 오류")]
    Database(#[from] sqlx::Error),
    #[error("인증 요청 처리 중")]
    Busy,
    #[error("인증 연산 실패")]
    Internal,
}

impl LoginError {
    /// 내부 로그인 오류를 gRPC 상태로 바꾸고, DB 오류는 요청 ID로 추적할 수 있게 한다.
    fn status(self, request_id: Uuid) -> Status {
        match self {
            Self::Database(e) => db_error(request_id, e),
            Self::Busy => Status::resource_exhausted("잠시 후 다시 로그인하세요."),
            Self::Internal => Status::internal("인증 요청을 처리할 수 없습니다."),
        }
    }
}

/// 인증 DB 오류를 요청 ID와 함께 기록하고 호출자에게 내부 처리 실패를 반환한다.
fn db_error(request_id: Uuid, error: sqlx::Error) -> Status {
    telemetry::log_db_error("authentication", None, Some(request_id), &error);
    Status::internal("인증 요청을 처리할 수 없습니다.")
}

/// 로그인 또는 세션 검증이 실패했을 때 계정 존재 여부를 구분하지 않는 인증 오류를 반환한다.
fn denied() -> Status {
    Status::unauthenticated("로그인 정보 또는 세션이 유효하지 않습니다.")
}

// 감사 기록에는 인증 여부, 식별된 대상, 처리 결과와 요청 ID만 남긴다.
/// 로그인·로그아웃의 성공 여부와 요청 ID를 기록한다. 로그인 처리 트랜잭션에서 호출하면 세션 상태와 같은 시점에 커밋된다.
async fn audit(
    conn: &mut PgConnection,
    request_id: Uuid,
    event: &str,
    success: bool,
    target: Option<i64>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO audit_logs
            (request_id, event_type, action, actor_type, actor_user_id,
             resource_type, resource_id, result, severity)
         VALUES ($1, $2::text::audit_logs_event_type, $3,
                 CASE WHEN $4 THEN 'USER' ELSE 'ANONYMOUS' END::audit_logs_actor_type,
                 $5, 'user', $6, CASE WHEN $4 THEN 'SUCCESS' ELSE 'DENIED' END::audit_logs_result_type,
                 CASE WHEN $4 THEN 'INFO' ELSE 'WARNING' END::audit_logs_severity_type)",
    )
    .bind(request_id.to_string())
    .bind(event)
    .bind(if event == "LOGIN" { "auth.login" } else { "auth.logout" })
    .bind(success)
    .bind(if success { target } else { None })
    .bind(target.map(|id| id.to_string()))
    .execute(conn)
    .await?;
    Ok(())
}

/// 저장된 PHC 문자열의 알고리즘·버전·비용 상한을 확인한 뒤 비밀번호 바이트를 검증한다. 손상된 해시는 검증 실패로 처리한다.
pub(crate) fn verify(password: &[u8], encoded: &str) -> bool {
    let Ok(hash) = PasswordHash::new(encoded) else {
        return false;
    };
    let Ok(params) = Params::try_from(&hash) else {
        return false;
    };
    // 손상된 PHC의 과도한 비용으로 메모리나 CPU가 고갈되는 것을 막는다.
    hash.algorithm.as_str() == "argon2id"
        && hash.version == Some(19)
        && params.m_cost() <= 131_072
        && params.t_cost() <= 10
        && params.p_cost() <= 8
        && Argon2::default().verify_password(password, &hash).is_ok()
}

/// 실패 횟수를 저장하고 임계 횟수에 도달하면 계정의 잠금 종료 시각을 기록한다.
async fn failed_attempt(
    conn: &mut PgConnection,
    user_id: i64,
    count: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE user_credentials SET failed_attempts = $2 WHERE user_id = $1")
        .bind(user_id)
        .bind(count)
        .execute(&mut *conn)
        .await?;
    if count == FAILURE_LIMIT {
        sqlx::query(
            "INSERT INTO user_password_locks (user_id, lock_end_time, cause)
             VALUES ($1, statement_timestamp() + make_interval(mins => $2), 'LOGIN_FAILURES')
             ON CONFLICT (user_id) DO UPDATE SET locked_at = EXCLUDED.locked_at,
                 lock_end_time = EXCLUDED.lock_end_time, cause = EXCLUDED.cause",
        )
        .bind(user_id)
        .bind(LOCK_MINUTES)
        .execute(conn)
        .await?;
    }
    Ok(())
}

/// 난수로 세션 토큰을 만들고 해시와 만료 시각을 저장한다. 실패 횟수를 초기화하고 토큰 원문은 응답에만 담는다.
async fn issue_session(conn: &mut PgConnection, user_id: i64) -> Result<LoginResponse, LoginError> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    SysRng
        .try_fill_bytes(&mut *bytes)
        .map_err(|_| LoginError::Internal)?;
    let access_token = URL_SAFE_NO_PAD.encode(&*bytes);
    let digest = Sha256::digest(access_token.as_bytes());
    let expires_at_unix_seconds = sqlx::query_scalar(
        "INSERT INTO user_sessions (user_id, token_hash, expires_at)
         VALUES ($1, $2, statement_timestamp() + make_interval(hours => $3))
         RETURNING floor(extract(epoch FROM expires_at))::bigint",
    )
    .bind(user_id)
    .bind(&digest[..])
    .bind(SESSION_HOURS)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query("UPDATE user_credentials SET failed_attempts = 0, last_login_at = statement_timestamp() WHERE user_id = $1")
        .bind(user_id).execute(conn).await?;
    Ok(LoginResponse {
        access_token,
        expires_at_unix_seconds,
    })
}

impl AuthenticationHandler {
    /// DB 핸들과 인증·계정 관리가 공유하는 해시 작업 세마포어를 받는다.
    pub fn new(db: Database, hash_slots: Arc<Semaphore>) -> Self {
        Self { db, hash_slots }
    }

    /// 비밀번호 검증을 블로킹 작업으로 분리하고 그동안 DB 연결을 놓는다. 이어서 세션 발급 여부와 감사 기록을 한 트랜잭션에서 확정한다.
    async fn login_inner(
        &self,
        login_id: String,
        password: Zeroizing<String>,
        request_id: Uuid,
    ) -> Result<Option<LoginResponse>, LoginError> {
        let permit = self
            .hash_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| LoginError::Busy)?;
        let credential: Option<(i64, String)> = sqlx::query_as(
            "SELECT user_id, password_hash FROM user_credentials WHERE login_id = $1",
        )
        .bind(&login_id)
        .fetch_optional(self.db.pool())
        .await?;

        // 비용이 큰 검증 동안 DB 연결과 행 잠금을 점유하지 않는다.
        let (credential, verified) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let encoded = credential
                .as_ref()
                .map_or(DUMMY_PHC, |(_, encoded)| encoded.as_str());
            let verified = verify(password.as_bytes(), encoded);
            (credential, verified)
        })
        .await
        .map_err(|_| LoginError::Internal)?;

        let mut tx = self.db.pool().begin().await?;
        let user_id = credential.as_ref().map(|(id, _)| *id);
        let session = match credential {
            Some((id, encoded)) => {
                Self::finish_login(&mut tx, id, &login_id, &encoded, verified).await?
            }
            None => None,
        };
        audit(&mut tx, request_id, "LOGIN", session.is_some(), user_id).await?;
        tx.commit().await?;
        Ok(session)
    }

    /// 자격 증명과 계정 행을 잠가 해시 검증 중 발생한 비밀번호 변경·계정 정지를 반영한다. 유효한 잠금이나 비밀번호 실패면 세션을 발급하지 않는다.
    async fn finish_login(
        tx: &mut Transaction<'_, Postgres>,
        user_id: i64,
        login_id: &str,
        encoded: &str,
        verified: bool,
    ) -> Result<Option<LoginResponse>, LoginError> {
        // 비밀번호 변경·계정 정지·동시 실패를 반영한 최종 상태에서 세션을 발급한다.
        let count: Option<i64> = sqlx::query_scalar(
            "SELECT c.failed_attempts FROM user_credentials c JOIN users u ON u.id = c.user_id
             WHERE c.user_id = $1 AND c.login_id = $2 AND c.password_hash = $3
               AND u.status = 'ACTIVE' AND NOT c.must_change_password FOR UPDATE OF c, u",
        )
        .bind(user_id)
        .bind(login_id)
        .bind(encoded)
        .fetch_optional(&mut **tx)
        .await?;
        let Some(mut count) = count else {
            return Ok(None);
        };

        let locked: Option<bool> = sqlx::query_scalar(
            "SELECT lock_end_time > statement_timestamp() FROM user_password_locks WHERE user_id = $1 FOR UPDATE",
        )
        .bind(user_id).fetch_optional(&mut **tx).await?;
        match locked {
            Some(true) => return Ok(None),
            Some(false) => {
                sqlx::query("DELETE FROM user_password_locks WHERE user_id = $1")
                    .bind(user_id)
                    .execute(&mut **tx)
                    .await?;
                count = 0;
            }
            None => {}
        }
        if !verified {
            failed_attempt(tx, user_id, (count + 1).min(FAILURE_LIMIT)).await?;
            return Ok(None);
        }
        Ok(Some(issue_session(tx, user_id).await?))
    }
}

#[tonic::async_trait]
impl Authentication for AuthenticationHandler {
    /// 로그인 입력 길이와 형식을 확인하고 성공하면 세션 토큰과 만료 시각, 실패하면 대응하는 gRPC 상태를 반환한다.
    async fn login(
        &self,
        request: Request<LoginRequest>,
    ) -> Result<Response<LoginResponse>, Status> {
        let request_id = telemetry::request_id(request.metadata());
        let input = request.into_inner();
        let password = Zeroizing::new(input.password);
        if input.login_id.trim().is_empty()
            || input.login_id.chars().count() > 100
            || input.login_id.contains('\0')
            || password.is_empty()
            || password.len() > 1024
        {
            return Err(Status::invalid_argument(
                "아이디 또는 비밀번호 형식이 유효하지 않습니다.",
            ));
        }
        self.login_inner(input.login_id, password, request_id)
            .await
            .map_err(|error| error.status(request_id))?
            .map(Response::new)
            .ok_or_else(denied)
    }

    /// 요청 헤더의 토큰 해시로 아직 유효한 해당 세션만 폐기하고 로그아웃 결과를 감사 기록과 함께 커밋한다.
    async fn logout(&self, request: Request<LogoutRequest>) -> Result<Response<()>, Status> {
        let request_id = telemetry::request_id(request.metadata());
        let digest = bearer_hash(request.metadata())?;
        let result = async {
            let mut tx = self.db.pool().begin().await?;
            let user_id: Option<i64> = sqlx::query_scalar(
                "UPDATE user_sessions SET revoked_at = statement_timestamp()
                 WHERE token_hash = $1 AND revoked_at IS NULL AND expires_at > statement_timestamp()
                 RETURNING user_id",
            )
            .bind(&digest[..])
            .fetch_optional(&mut *tx)
            .await?;
            audit(&mut tx, request_id, "LOGOUT", user_id.is_some(), user_id).await?;
            tx.commit().await?;
            Ok::<_, sqlx::Error>(user_id)
        }
        .await
        .map_err(|error| db_error(request_id, error))?;
        result.map(|_| Response::new(())).ok_or_else(denied)
    }
}

#[cfg(test)]
mod tests;
