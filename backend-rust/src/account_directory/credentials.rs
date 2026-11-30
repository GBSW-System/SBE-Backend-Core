use super::*;
use crate::authentication::verify;
use argon2::{Argon2, PasswordHasher, password_hash::SaltString};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{TryRng, rngs::SysRng};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

fn purpose(v: i32) -> Result<&'static str, Status> {
    match TicketPurpose::try_from(v) {
        Ok(TicketPurpose::Invite) => Ok("INVITE"),
        Ok(TicketPurpose::Reset) => Ok("RESET"),
        _ => Err(invalid()),
    }
}
fn invalid_ticket() -> Status {
    Status::unauthenticated("초대 또는 재설정 토큰이 유효하지 않습니다.")
}
fn password(s: &str) -> Result<(), Status> {
    if s.chars().count() < 12 || s.len() > 1024 || s.contains('\0') {
        Err(invalid())
    } else {
        Ok(())
    }
}
fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>, Status> {
    let mut buf = Zeroizing::new([0u8; N]);
    SysRng
        .try_fill_bytes(&mut *buf)
        .map_err(|_| Status::internal("인증 키 생성 실패"))?;
    Ok(buf)
}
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
