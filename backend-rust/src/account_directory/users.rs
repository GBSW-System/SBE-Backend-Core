//! 계정의 공개 정보·개인정보·환경설정·세션을 요청자의 권한과 대상 사용자에 맞게 읽거나 변경한다.

use super::*;
use sqlx::{Row, postgres::PgRow};

/// 사용자 행의 식별자, 이름, 유형, 상태 및 버전을 계정 요약 응답으로 옮긴다.
fn summary(r: PgRow) -> UserSummary {
    UserSummary {
        id: r.get("id"),
        name: r.get("name"),
        account_type: r.get("account_type"),
        status: r.get("status"),
        revision: r.get("version"),
        reset_requested_at: r.get("reset_requested_at"),
    }
}
/// 지정된 사용자 ID의 현재 계정 요약을 읽고 없는 계정에는 조회 오류를 반환한다.
async fn user(conn: &mut PgConnection, target: i64) -> Result<UserSummary, Status> {
    sqlx::query("SELECT id,name,account_type::text,status::text,version,NULL::bigint AS reset_requested_at FROM users WHERE id=$1")
        .bind(id(target)?)
        .fetch_optional(conn)
        .await
        .map_err(db_err)?
        .map(summary)
        .ok_or_else(missing)
}
/// 대상 ID를 생략하면 현재 사용자로 조회하고 명시적으로 대상을 지정하면 계정 관리 권한을 요구한다.
pub(super) async fn get_user(
    d: &AccountDirectory,
    req: Request<UserTarget>,
) -> Result<Response<UserSummary>, Status> {
    let target = req.get_ref().user_id;
    let mut s = d.session(&req, target.map(|_| ACCOUNTS), false).await?;
    let item = user(&mut s.tx, target.unwrap_or(s.actor)).await?;
    s.finish(item).await
}
/// 이름 검색과 ID 커서를 적용한다. 재설정 목록이면 요청 기록이 남은 사용자로 범위를 좁힌다.
async fn list(
    d: &AccountDirectory,
    req: Request<PageRequest>,
    resets: bool,
) -> Result<Response<UserPage>, Status> {
    let mut s = d.session(&req, Some(ACCOUNTS), false).await?;
    let q = req.into_inner();
    if q.query.as_ref().is_some_and(|t| !valid_text(t, 100)) {
        return Err(invalid());
    }
    let mut items=sqlx::query("SELECT id,name,account_type::text,status::text,version,
        (CASE WHEN $3 THEN (SELECT extract(epoch FROM pr.requested_at)::bigint FROM password_reset_requests pr WHERE pr.user_id=u.id) END) AS reset_requested_at FROM users u WHERE id>$1
      AND ($2::text IS NULL OR strpos(lower(name COLLATE \"C\"),lower($2 COLLATE \"C\"))>0)
      AND (NOT $3 OR EXISTS(SELECT FROM password_reset_requests pr WHERE pr.user_id=u.id AND pr.dismissed_at IS NULL AND pr.requested_at>statement_timestamp()-interval '24 hours')) ORDER BY id LIMIT 21")
       .bind(after(q.after_id)?).bind(q.query).bind(resets).fetch_all(&mut *s.tx).await.map_err(db_err)?
       .into_iter().map(summary).collect();
    let next_after_id = page(&mut items, |r| r.id);
    s.finish(UserPage {
        items,
        next_after_id,
    })
    .await
}
/// 계정 관리 권한을 확인해 검색 조건에 맞는 사용자 목록을 반환한다.
pub(super) async fn list_users(
    d: &AccountDirectory,
    req: Request<PageRequest>,
) -> Result<Response<UserPage>, Status> {
    list(d, req, false).await
}
/// 비밀번호 재설정 요청이 접수된 사용자만 관리자가 검토할 수 있도록 조회한다.
pub(super) async fn list_reset_requests(
    d: &AccountDirectory,
    req: Request<PageRequest>,
) -> Result<Response<UserPage>, Status> {
    list(d, req, true).await
}
/// 기대 리비전, 대상 계정에 대한 관리 권한과 자기 계정 비활성화 여부를 검사한 뒤 이름·상태 및 이력을 갱신한다.
pub(super) async fn update_user(
    d: &AccountDirectory,
    req: Request<UserChange>,
) -> Result<Response<UserSummary>, Status> {
    let mut s = d.session(&req, Some(ACCOUNTS), true).await?;
    let q = req.into_inner();
    let target = id(q.user_id)?;
    let rev = revision(q.expected_revision)?;
    if q.name.is_none() && q.status.is_none()
        || q.name.as_ref().is_some_and(|n| !valid_text(n, 100))
        || q.status
            .as_deref()
            .is_some_and(|v| !matches!(v, "PENDING" | "ACTIVE" | "INACTIVE" | "STOPPED"))
    {
        return Err(invalid());
    }
    guard_privileged(&mut s.tx, s.actor, target).await?;
    let prev = user(&mut s.tx, target).await?;
    if prev.revision != rev {
        return Err(conflict());
    }
    if q.status.as_deref().is_some_and(|st| st != "ACTIVE") && target == s.actor {
        return Err(denied());
    }
    let status_changed = q.status.as_deref().is_some_and(|st| st != prev.status);
    let updated=sqlx::query("UPDATE users SET name=coalesce($3,name),status=coalesce($4::text::users_status_type,status),
        stopped_at=CASE WHEN $4='STOPPED' THEN coalesce(stopped_at,statement_timestamp()) WHEN $4 IS NOT NULL THEN NULL ELSE stopped_at END,
        stopped_cause=CASE WHEN $4 IS NOT NULL AND $4!='STOPPED' THEN NULL ELSE stopped_cause END,version=version+1
        WHERE id=$1 AND version=$2 RETURNING id,name,account_type::text,status::text,version,NULL::bigint AS reset_requested_at")
        .bind(target).bind(rev).bind(q.name).bind(&q.status).fetch_optional(&mut *s.tx).await.map_err(db_err)?.map(summary).ok_or_else(conflict)?;
    if status_changed {
        sqlx::query("DELETE FROM account_tickets WHERE user_id=$1")
            .bind(target)
            .execute(&mut *s.tx)
            .await
            .map_err(db_err)?;
        sqlx::query("UPDATE user_sessions SET revoked_at=statement_timestamp() WHERE user_id=$1 AND revoked_at IS NULL AND expires_at>statement_timestamp()").bind(target).execute(&mut *s.tx).await.map_err(db_err)?;
    }
    if status_changed {
        let data = serde_json::json!({"previousStatus":prev.status,"newStatus":updated.status,"revision":updated.revision});
        sqlx::query("INSERT INTO user_history(user_id,actor_user_id,event_type,data) VALUES($1,$2,'STATUS_CHANGED',$3)")
            .bind(target).bind(s.actor).bind(&data).execute(&mut *s.tx).await.map_err(db_err)?;
        sqlx::query("INSERT INTO audit_logs(request_id,actor_type,actor_user_id,event_type,action,resource_type,resource_id,result,data)
            VALUES($1,'USER',$2,'EDIT','account.status_changed','user',$3,'SUCCESS',$4)")
            .bind(s.request_id.to_string()).bind(s.actor).bind(target.to_string()).bind(data).execute(&mut *s.tx).await.map_err(db_err)?;
    } else {
        history(&mut s.tx, s.actor, target, "UPDATED").await?;
        s.log("EDIT", "account.updated", "user", target).await?;
    }
    s.finish(updated).await
}
/// 로그인 사용자의 만료·폐기되지 않은 세션을 페이지로 읽고 토큰 해시를 비교해 현재 세션을 표시한다.
pub(super) async fn list_sessions(
    d: &AccountDirectory,
    req: Request<SessionPageRequest>,
) -> Result<Response<SessionPage>, Status> {
    let mut s = d.session(&req, None, false).await?;
    let mut items=sqlx::query("SELECT public_id AS id,extract(epoch FROM created_at)::bigint AS created,extract(epoch FROM expires_at)::bigint AS expires,token_hash=$3 AS current FROM user_sessions
      WHERE user_id=$1 AND public_id>$2 AND revoked_at IS NULL AND expires_at>statement_timestamp() ORDER BY public_id LIMIT 21")
       .bind(s.actor).bind(after(req.get_ref().after_id)?).bind(s.hash.as_slice()).fetch_all(&mut *s.tx).await.map_err(db_err)?
       .into_iter().map(|r|SessionSummary{id:r.get("id"),created_at:r.get("created"),expires_at:r.get("expires"),current:r.get("current")}).collect();
    let next_after_id = page(&mut items, |r| r.id);
    s.finish(SessionPage {
        items,
        next_after_id,
    })
    .await
}
/// 세션 ID를 지정한 본인 요청 또는 관리자 요청을 처리한다. 관리자 경로는 지정한 사용자의 단일·전체 세션을 회수할 수 있다.
pub(super) async fn revoke_sessions(
    d: &AccountDirectory,
    req: Request<RevokeRequest>,
) -> Result<Response<()>, Status> {
    let q = req.get_ref();
    let mut s = d.session(&req, q.user_id.map(|_| ACCOUNTS), true).await?;
    let target = id(q.user_id.unwrap_or(s.actor))?;
    let session = q.session_id.map(id).transpose()?;
    if q.user_id.is_none() && session.is_none() {
        return Err(invalid());
    }
    if q.user_id.is_some() {
        user(&mut s.tx, target).await?;
        guard_privileged(&mut s.tx, s.actor, target).await?;
    }
    let n=sqlx::query("UPDATE user_sessions SET revoked_at=statement_timestamp() WHERE user_id=$1 AND revoked_at IS NULL AND expires_at>statement_timestamp() AND ($2::bigint IS NULL OR public_id=$2)")
        .bind(target).bind(session).execute(&mut *s.tx).await.map_err(db_err)?.rows_affected();
    if session.is_some() && n == 0 {
        return Err(missing());
    }
    if n > 0 {
        s.log("SECURITY", "session.revoked", "user", target).await?;
    }
    s.finish(()).await
}
/// 저장된 테마·언어·시간대·알림 여부 및 리비전을 환경설정 메시지로 변환한다.
fn pref(r: PgRow) -> Preferences {
    Preferences {
        theme: r.get("theme"),
        language: r.get("language"),
        timezone: r.get("timezone"),
        notifications: r.get("notification_enabled"),
        email_notifications: r.get("email_notification_enabled"),
        revision: r.get("revision"),
    }
}
/// 로그인 사용자의 설정을 읽고 아직 설정 행이 없으면 한국어·서울 시간대와 리비전 0의 기본값을 반환한다.
pub(super) async fn get_preferences(
    d: &AccountDirectory,
    req: Request<()>,
) -> Result<Response<Preferences>, Status> {
    let mut s = d.session(&req, None, false).await?;
    let item=sqlx::query("SELECT theme::text,language,timezone,notification_enabled,email_notification_enabled,revision FROM user_preferences WHERE user_id=$1")
        .bind(s.actor).fetch_optional(&mut *s.tx).await.map_err(db_err)?.map(pref).unwrap_or_else(||Preferences{theme:"SYSTEM".into(),language:"ko-KR".into(),timezone:"Asia/Seoul".into(),notifications:true,email_notifications:true,revision:0});
    s.finish(item).await
}
/// 지정한 필드와 시간대 이름을 확인하고 기대 리비전에 맞을 때만 사용자 설정을 변경한다.
pub(super) async fn update_preferences(
    d: &AccountDirectory,
    req: Request<PreferenceChange>,
) -> Result<Response<Preferences>, Status> {
    let mut s = d.session(&req, None, false).await?;
    let q = req.into_inner();
    let rev = revision(q.expected_revision)?;
    if q.theme.is_none()
        && q.language.is_none()
        && q.timezone.is_none()
        && q.notifications.is_none()
        && q.email_notifications.is_none()
        || q.theme
            .as_deref()
            .is_some_and(|t| !matches!(t, "LIGHT" | "DARK" | "SYSTEM"))
        || q.language.as_ref().is_some_and(|t| {
            !valid_text(t, 16) || !t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        || q.timezone.as_ref().is_some_and(|t| !valid_text(t, 64))
    {
        return Err(invalid());
    }
    if let Some(tz) = &q.timezone {
        let valid: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT FROM pg_timezone_names WHERE name=$1)")
                .bind(tz)
                .fetch_one(&mut *s.tx)
                .await
                .map_err(db_err)?;
        if !valid {
            return Err(invalid());
        }
    }
    sqlx::query("INSERT INTO user_preferences(user_id) VALUES($1) ON CONFLICT DO NOTHING")
        .bind(s.actor)
        .execute(&mut *s.tx)
        .await
        .map_err(db_err)?;
    let item=sqlx::query("UPDATE user_preferences SET theme=coalesce($3::text::user_preferences_theme_type,theme),language=coalesce($4,language),timezone=coalesce($5,timezone),
       notification_enabled=coalesce($6,notification_enabled),email_notification_enabled=coalesce($7,email_notification_enabled),revision=revision+1 WHERE user_id=$1 AND revision=$2
       RETURNING theme::text,language,timezone,notification_enabled,email_notification_enabled,revision")
       .bind(s.actor).bind(rev).bind(q.theme).bind(q.language).bind(q.timezone).bind(q.notifications).bind(q.email_notifications)
       .fetch_optional(&mut *s.tx).await.map_err(db_err)?.map(pref).ok_or_else(conflict)?;
    s.log("EDIT", "preferences.updated", "user", s.actor)
        .await?;
    s.finish(item).await
}
/// 개인정보 행에서 이메일·전화번호·생년월일과 리비전을 프로필 응답으로 변환한다.
fn private(r: PgRow) -> PrivateProfile {
    PrivateProfile {
        school_email: r.get("school_email"),
        pending_school_email: r.get("pending_school_email"),
        phone_number: r.get("phone_number"),
        birth_date: r.get("birth_date"),
        revision: r.get("revision"),
    }
}
/// 대상 사용자의 개인정보를 읽고 그 접근을 감사 기록에 남긴다. 타인을 대상으로 하는 경로에는 별도 개인정보 관리 권한이 필요하다.
pub(super) async fn get_private_profile(
    d: &AccountDirectory,
    req: Request<UserTarget>,
) -> Result<Response<PrivateProfile>, Status> {
    let target = req.get_ref().user_id;
    let mut s = d.session(&req, target.map(|_| PRIVATE), false).await?;
    let target = id(target.unwrap_or(s.actor))?;
    user(&mut s.tx, target).await?;
    let p=sqlx::query("SELECT pending_school_email,school_email,phone_number,birth_date::text,revision FROM user_private_profiles WHERE user_id=$1")
        .bind(target).fetch_optional(&mut *s.tx).await.map_err(db_err)?.map(private).unwrap_or_default();
    s.log("ACCESS", "private_profile.read", "private_profile", target)
        .await?;
    s.finish(p).await
}
/// 기대 리비전을 확인해 선택한 개인정보 필드만 변경한다. 생략한 필드는 유지하고 명시한 빈 값은 지운다.
pub(super) async fn update_private_profile(
    d: &AccountDirectory,
    req: Request<PrivateChange>,
) -> Result<Response<PrivateProfile>, Status> {
    let mut s = d
        .session(&req, req.get_ref().user_id.map(|_| PRIVATE), false)
        .await?;
    let q = req.into_inner();
    let target = id(q.user_id.unwrap_or(s.actor))?;
    let rev = revision(q.expected_revision)?;
    if q.school_email.is_none() && q.phone_number.is_none() && q.birth_date.is_none()
        || q.school_email.as_ref().is_some_and(|v| {
            !v.is_empty()
                && (!valid_text(v, 254) || !v.contains('@') || v.chars().any(char::is_whitespace))
        })
        || q.phone_number.as_ref().is_some_and(|v| {
            v.len() > 20
                || !v
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b"+- ()".contains(&b))
        })
        || q.birth_date.as_ref().is_some_and(|v| {
            !v.is_empty()
                && (v.len() != 10
                    || !v.bytes().enumerate().all(|(i, b)| {
                        if matches!(i, 4 | 7) {
                            b == b'-'
                        } else {
                            b.is_ascii_digit()
                        }
                    }))
        })
    {
        return Err(invalid());
    }
    user(&mut s.tx, target).await?;
    sqlx::query("INSERT INTO user_private_profiles(user_id) VALUES($1) ON CONFLICT DO NOTHING")
        .bind(target)
        .execute(&mut *s.tx)
        .await
        .map_err(db_err)?;
    let item=sqlx::query("UPDATE user_private_profiles SET school_email=CASE WHEN $3::text IS NULL OR NOT $6 THEN school_email ELSE nullif($3,'') END,
        pending_school_email=CASE WHEN $3::text IS NULL THEN pending_school_email WHEN $6 THEN NULL ELSE nullif($3,'') END,
        phone_number=CASE WHEN $4::text IS NULL THEN phone_number ELSE nullif($4,'') END,
        birth_date=CASE WHEN $5::text IS NULL THEN birth_date ELSE nullif($5,'')::date END,revision=revision+1 WHERE user_id=$1 AND revision=$2
        RETURNING pending_school_email,school_email,phone_number,birth_date::text,revision").bind(target).bind(rev).bind(q.school_email).bind(q.phone_number).bind(q.birth_date).bind(q.user_id.is_some())
        .fetch_optional(&mut *s.tx).await.map_err(db_err)?.map(private).ok_or_else(conflict)?;
    s.log("EDIT", "private_profile.updated", "private_profile", target)
        .await?;
    s.finish(item).await
}
/// 사용자 변경 이력의 ID·이벤트 유형·작업자·발생 시각을 ID 커서 순서로 반환한다.
pub(super) async fn user_history(
    d: &AccountDirectory,
    req: Request<UserPageRequest>,
) -> Result<Response<HistoryPage>, Status> {
    let mut s = d
        .session(&req, req.get_ref().user_id.map(|_| ACCOUNTS), false)
        .await?;
    let q = req.into_inner();
    let target = id(q.user_id.unwrap_or(s.actor))?;
    user(&mut s.tx, target).await?;
    let mut items=sqlx::query("SELECT user_sequence AS id,event_type::text,actor_user_id,extract(epoch FROM created_at)::bigint AS recorded,CASE WHEN event_type='STATUS_CHANGED' AND data->>'previousStatus' IN ('PENDING','ACTIVE','INACTIVE','STOPPED') THEN data->>'previousStatus' END AS old_status,
        CASE WHEN event_type='STATUS_CHANGED' AND data->>'newStatus' IN ('PENDING','ACTIVE','INACTIVE','STOPPED') THEN data->>'newStatus' END AS new_status,
        CASE WHEN event_type='STATUS_CHANGED' AND pg_input_is_valid(data->>'revision','bigint') THEN (data->>'revision')::bigint END AS revision FROM user_history WHERE user_id=$1 AND user_sequence>$2 ORDER BY user_sequence LIMIT 21")
        .bind(target).bind(after(q.after_id)?).fetch_all(&mut *s.tx).await.map_err(db_err)?.into_iter().map(|r|HistoryEntry{id:r.get("id"),event_type:r.get("event_type"),actor_user_id:r.get("actor_user_id"),recorded_at:r.get("recorded"),previous_status:r.get("old_status"),new_status:r.get("new_status"),revision:r.get("revision")}).collect();
    let next_after_id = page(&mut items, |r| r.id);
    s.finish(HistoryPage {
        items,
        next_after_id,
    })
    .await
}
