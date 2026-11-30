//! 초대·비밀번호 재설정 티켓을 발급하고 한 번만 사용한다. 자격 증명 변경 시 기존 접근 수단도 함께 폐기한다.

use super::*;
use crate::authentication::verify;
use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{TryRng, rngs::SysRng};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// 티켓 목적을 DB에 저장하는 초대·재설정 코드로 바꾸고 다른 값은 거부한다.
fn purpose(v: i32) -> Result<&'static str, Status> {
    match TicketPurpose::try_from(v) {
        Ok(TicketPurpose::Invite) => Ok("INVITE"),
        Ok(TicketPurpose::Reset) => Ok("RESET"),
        _ => Err(invalid()),
    }
}
/// 만료·재사용·목적 불일치 등을 구별하기 어려운 공통 티켓 인증 오류를 반환한다.
fn invalid_ticket() -> Status {
    Status::unauthenticated("초대 또는 재설정 토큰이 유효하지 않습니다.")
}
/// 새 비밀번호의 최소 글자 수, 최대 바이트 수와 널 문자 포함 여부를 검사한다.
fn password(s: &str) -> Result<(), Status> {
    if s.chars().count() < 12 || s.len() > 1024 || s.contains('\0') {
        Err(invalid())
    } else {
        Ok(())
    }
}
/// 운영체제 난수원에서 고정 길이 바이트를 읽고 사용 후 지울 수 있는 버퍼로 감싼다.
fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>, Status> {
    let mut buf = Zeroizing::new([0u8; N]);
    SysRng
        .try_fill_bytes(&mut *buf)
        .map_err(|_| Status::internal("인증 키 생성 실패"))?;
    Ok(buf)
}
/// 공유 작업 슬롯을 확보해 블로킹 스레드에서 새 비밀번호를 해시한다. 현재 비밀번호와 해시가 전달된 경우 먼저 일치 여부를 검사한다.
async fn hash_password(
    hash_slots: &Arc<Semaphore>,
    new: Zeroizing<String>,
    current: Option<(Zeroizing<String>, String)>,
) -> Result<String, Status> {
    password(&new)?;
    let permit = hash_slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| Status::resource_exhausted("잠시 후 다시 시도하세요."))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if let Some((current, hash)) = current {
            if !verify(current.as_bytes(), &hash) {
                return Err(Status::unauthenticated(
                    "기존 비밀번호가 올바르지 않습니다.",
                ));
            }
        }
        let salt = SaltString::encode_b64(&*random::<16>()?)
            .map_err(|_| Status::internal("인증 처리 실패"))?;
        Argon2::default()
            .hash_password(new.as_bytes(), &salt)
            .map(|s| s.to_string())
            .map_err(|_| Status::internal("인증 처리 실패"))
    })
    .await
    .map_err(|_| Status::internal("인증 처리 실패"))?
}
/// 계정 관리자 권한과 대상의 계정 상태를 확인하고 15분간 유효한 일회용 티켓을 발급한다. 재발급하면 이전 해시를 교체한다.
pub(super) async fn issue_ticket(
    d: &AccountDirectory,
    req: Request<IssueTicketRequest>,
) -> Result<Response<IssuedTicket>, Status> {
    let mut s = d.session(&req, Some(ACCOUNTS), true).await?;
    let q = req.into_inner();
    let target = id(q.user_id)?;
    let kind = purpose(q.purpose)?;
    let status: String =
        sqlx::query_scalar("SELECT status::text FROM users WHERE id=$1 FOR UPDATE")
            .bind(target)
            .fetch_optional(&mut *s.tx)
            .await
            .map_err(db_err)?
            .ok_or_else(missing)?;
    guard_privileged(&mut s.tx, s.actor, target).await?;
    let existing: Option<String> =
        sqlx::query_scalar("SELECT login_id FROM user_credentials WHERE user_id=$1")
            .bind(target)
            .fetch_optional(&mut *s.tx)
            .await
            .map_err(db_err)?;
    let login = match (kind, existing, q.login_id) {
        ("INVITE", None, Some(login))
            if matches!(status.as_str(), "PENDING" | "ACTIVE") && valid_text(&login, 100) =>
        {
            login
        }
        ("RESET", Some(login), None) if status == "ACTIVE" => login,
        _ => {
            return Err(Status::failed_precondition(
                "계정 상태 또는 로그인 ID를 확인하세요.",
            ));
        }
    };
    let token = URL_SAFE_NO_PAD.encode(&*random::<32>()?);
    let hash = Sha256::digest(token.as_bytes());
    let expires_at=sqlx::query_scalar("INSERT INTO account_tickets(user_id,purpose,login_id,token_hash,expires_at,issued_by)
        VALUES($1,$2,$3,$4,statement_timestamp()+interval '15 minutes',$5) ON CONFLICT(user_id) DO UPDATE SET
        purpose=EXCLUDED.purpose,login_id=EXCLUDED.login_id,token_hash=EXCLUDED.token_hash,expires_at=EXCLUDED.expires_at,issued_by=EXCLUDED.issued_by
        RETURNING extract(epoch FROM expires_at)::bigint")
        .bind(target).bind(kind).bind(login).bind(&hash[..]).bind(s.actor).fetch_one(&mut *s.tx).await.map_err(db_err)?;
    if kind == "RESET" {
        sqlx::query("DELETE FROM password_reset_requests WHERE user_id=$1")
            .bind(target)
            .execute(&mut *s.tx)
            .await
            .map_err(db_err)?;
    }
    s.log(
        "SECURITY",
        if kind == "RESET" {
            "password.reset_issued"
        } else {
            "account.invited"
        },
        "user",
        target,
    )
    .await?;
    s.finish(IssuedTicket { token, expires_at }).await
}
/// 활성 계정의 로그인 ID에 맞는 요청만 저장하고 중복 요청은 한 건으로 합친다. 호출 응답에는 계정 존재 여부가 드러나지 않는다.
pub(super) async fn request_password_reset(
    d: &AccountDirectory,
    req: Request<ResetRequest>,
) -> Result<Response<()>, Status> {
    let login = req.into_inner().login_id;
    if !valid_text(&login, 100) {
        return Err(invalid());
    }
    // 중복 요청은 한 행으로 합치고, 존재하는 계정과 미등록 계정에 같은 응답을 반환한다.
    sqlx::query("INSERT INTO password_reset_requests(user_id) SELECT c.user_id FROM user_credentials c JOIN users u ON u.id=c.user_id
        WHERE c.login_id=$1 AND u.status='ACTIVE' ON CONFLICT(user_id) DO NOTHING").bind(login).execute(d.db.pool()).await.map_err(db_err)?;
    Ok(Response::new(()))
}
/// 티켓과 새 비밀번호를 확인한 뒤 발급자의 현재 권한을 다시 검사한다. 티켓 소비와 비밀번호 반영을 같은 트랜잭션으로 처리한다.
pub(super) async fn redeem_ticket(
    d: &AccountDirectory,
    req: Request<RedeemTicketRequest>,
) -> Result<Response<()>, Status> {
    let rid = telemetry::request_id(req.metadata());
    let q = req.into_inner();
    let kind = purpose(q.purpose)?;
    if q.token.len() != 43
        || !q
            .token
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return Err(invalid_ticket());
    }
    let hash = Sha256::digest(q.token.as_bytes());
    let new = Zeroizing::new(q.new_password);
    let target:i64=sqlx::query_scalar("SELECT user_id FROM account_tickets WHERE token_hash=$1 AND purpose=$2 AND expires_at>statement_timestamp()")
        .bind(&hash[..]).bind(kind).fetch_optional(d.db.pool()).await.map_err(db_err)?.ok_or_else(invalid_ticket)?;
    let encoded = hash_password(&d.hash_slots, new, None).await?;
    let mut tx = d.db.pool().begin().await.map_err(db_err)?;
    sqlx::query("SELECT id FROM permissions WHERE code='core.access.manage' AND service_id IS NULL AND is_system FOR SHARE")
        .fetch_one(&mut *tx).await.map_err(db_err)?;
    let status: String =
        sqlx::query_scalar("SELECT status::text FROM users WHERE id=$1 FOR UPDATE")
            .bind(target)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?
            .ok_or_else(invalid_ticket)?;
    // 티켓 삭제와 비밀번호 저장을 같은 트랜잭션에서 처리해 성공한 티켓은 한 번만 쓰게 한다.
    let (login,issuer):(String,Option<i64>)=sqlx::query_as("DELETE FROM account_tickets WHERE user_id=$1 AND token_hash=$2 AND purpose=$3 AND expires_at>statement_timestamp() RETURNING login_id,issued_by")
        .bind(target).bind(&hash[..]).bind(kind).fetch_optional(&mut *tx).await.map_err(db_err)?.ok_or_else(invalid_ticket)?;
    let issuer = issuer.ok_or_else(invalid_ticket)?;
    if !capability(&mut tx, issuer, ACCOUNTS).await? {
        return Err(invalid_ticket());
    }
    guard_privileged(&mut tx, issuer, target).await?;
    match kind {
        "INVITE" if matches!(status.as_str(), "PENDING" | "ACTIVE") => {
            sqlx::query(
                "INSERT INTO user_credentials(user_id,login_id,password_hash) VALUES($1,$2,$3)",
            )
            .bind(target)
            .bind(login)
            .bind(encoded)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
            sqlx::query("UPDATE users SET status='ACTIVE',version=version+1 WHERE id=$1")
                .bind(target)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
        }
        "RESET" if status == "ACTIVE" => {
            let n=sqlx::query("UPDATE user_credentials SET password_hash=$3,must_change_password=false,failed_attempts=0,password_changed_at=statement_timestamp() WHERE user_id=$1 AND login_id=$2")
                .bind(target).bind(login).bind(encoded).execute(&mut *tx).await.map_err(db_err)?.rows_affected();
            if n != 1 {
                return Err(invalid_ticket());
            }
        }
        _ => return Err(invalid_ticket()),
    }
    clear_access(&mut tx, target).await?;
    history(&mut tx, target, target, "PASSWORD_CHANGED").await?;
    audit(
        &mut tx,
        rid,
        target,
        "SECURITY",
        if kind == "RESET" {
            "password.reset"
        } else {
            "account.activated"
        },
        "user",
        target,
    )
    .await?;
    tx.commit().await.map_err(db_err)?;
    Ok(Response::new(()))
}
/// 사용자의 잠금·재설정 요청·남은 티켓을 지우고 폐기되지 않은 기존 로그인 세션에 폐기 시각을 기록한다.
async fn clear_access(conn: &mut PgConnection, target: i64) -> Result<(), Status> {
    sqlx::query("DELETE FROM user_password_locks WHERE user_id=$1")
        .bind(target)
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;
    sqlx::query("DELETE FROM password_reset_requests WHERE user_id=$1")
        .bind(target)
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;
    sqlx::query("DELETE FROM account_tickets WHERE user_id=$1")
        .bind(target)
        .execute(&mut *conn)
        .await
        .map_err(db_err)?;
    sqlx::query("UPDATE user_sessions SET revoked_at=statement_timestamp() WHERE user_id=$1 AND revoked_at IS NULL").bind(target).execute(conn).await.map_err(db_err)?;
    Ok(())
}
/// 현재 비밀번호와 세션으로 본인을 확인한 뒤 이전 해시가 동일할 때만 교체한다. 보안 이력과 세션 회수도 함께 커밋한다.
pub(super) async fn change_password(
    d: &AccountDirectory,
    req: Request<PasswordChange>,
) -> Result<Response<()>, Status> {
    let hash = bearer_hash(req.metadata())?;
    let rid = telemetry::request_id(req.metadata());
    let q = req.into_inner();
    let old = Zeroizing::new(q.current_password);
    if old.is_empty() || old.len() > 1024 {
        return Err(invalid());
    }
    let snapshot:String=sqlx::query_scalar("SELECT c.password_hash FROM user_sessions s JOIN user_credentials c USING(user_id) JOIN users u ON u.id=c.user_id
        WHERE s.token_hash=$1 AND s.revoked_at IS NULL AND s.expires_at>statement_timestamp() AND u.status='ACTIVE'")
        .bind(hash.as_slice()).fetch_optional(d.db.pool()).await.map_err(db_err)?.ok_or_else(||Status::unauthenticated("유효한 세션이 필요합니다."))?;
    let new = hash_password(
        &d.hash_slots,
        Zeroizing::new(q.new_password),
        Some((old, snapshot.clone())),
    )
    .await?;
    let mut tx = d.db.pool().begin().await.map_err(db_err)?;
    let (actor, _) = global_actor(&mut tx, &hash, "").await?;
    let changed=sqlx::query("UPDATE user_credentials SET password_hash=$3,password_changed_at=statement_timestamp(),failed_attempts=0,must_change_password=false WHERE user_id=$1 AND password_hash=$2")
        .bind(actor).bind(snapshot).bind(new).execute(&mut *tx).await.map_err(db_err)?.rows_affected();
    if changed != 1 {
        return Err(conflict());
    }
    clear_access(&mut tx, actor).await?;
    history(&mut tx, actor, actor, "PASSWORD_CHANGED").await?;
    audit(
        &mut tx,
        rid,
        actor,
        "SECURITY",
        "password.changed",
        "user",
        actor,
    )
    .await?;
    tx.commit().await.map_err(db_err)?;
    Ok(Response::new(()))
}
