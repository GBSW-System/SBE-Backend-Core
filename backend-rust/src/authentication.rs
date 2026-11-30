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
pub(crate) fn password_hash_slots() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(4))
}
// 등록되지 않은 아이디도 기본 비용의 Argon2id 연산을 거친다. 실제 계정에 쓰는 해시가 아니다.
const DUMMY_PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2JlLWR1bW15LXNhbHQ$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

pub struct AuthenticationHandler {
    db: Database,
    hash_slots: Arc<Semaphore>,
}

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
    fn status(self, request_id: Uuid) -> Status {
        match self {
            Self::Database(e) => db_error(request_id, e),
            Self::Busy => Status::resource_exhausted("잠시 후 다시 로그인하세요."),
            Self::Internal => Status::internal("인증 요청을 처리할 수 없습니다."),
        }
    }
}

fn db_error(request_id: Uuid, error: sqlx::Error) -> Status {
    telemetry::log_db_error("authentication", None, Some(request_id), &error);
    Status::internal("인증 요청을 처리할 수 없습니다.")
}

fn denied() -> Status {
    Status::unauthenticated("로그인 정보 또는 세션이 유효하지 않습니다.")
}

// 감사 기록에는 인증 여부, 식별된 대상, 처리 결과와 요청 ID만 남긴다.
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
    pub fn new(db: Database, hash_slots: Arc<Semaphore>) -> Self {
        Self { db, hash_slots }
    }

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
