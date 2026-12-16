//! 사용자 세션과 서브 백엔드를 연결하는 단기 위임 토큰의 발급 조건과 사용 시점의 재검증을 담당한다.

use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{TryRng, rngs::SysRng};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

struct DelegationPolicy {
    user_permission: Option<String>,
    self_placements: bool,
}

/// 학급 제약, 사용자에게 필요한 전역 권한과 본인 배정 조회 허용 여부를 함께 확인한다.
async fn delegation_policy(
    db: &mut PgConnection,
    scope: &str,
    class: Option<i64>,
) -> Result<DelegationPolicy, Status> {
    let invalid = || Status::invalid_argument("지원하지 않는 작업 또는 대상 학급입니다.");
    let valid_class = if scope == "roster.delegated" {
        class.is_some_and(|id| id > 0)
    } else {
        class.is_none()
    };
    if !valid_class || !crate::school_services::valid_service_scope(scope) {
        return Err(invalid());
    }
    let (user_permission, self_placements) = sqlx::query_as(
        "SELECT required.code::text, scope.delegation_self_placements FROM permissions AS scope
         LEFT JOIN permissions AS required ON required.id=scope.delegation_user_permission_id
         WHERE scope.code COLLATE \"C\"=$1 AND scope.service_id IS NULL AND scope.is_system AND scope.delegation_enabled
         FOR SHARE OF scope",
    )
    .bind(format!("service-account.{scope}"))
    .fetch_optional(db)
    .await
    .map_err(db_error)?
    .ok_or_else(invalid)?;
    Ok(DelegationPolicy {
        user_permission,
        self_placements,
    })
}

/// 사용자가 해당 학급의 담임이며 서비스에도 그 학급의 명단 열람이 승인됐는지 검사한다.
async fn class_access(
    db: &mut PgConnection,
    user: i64,
    service: i64,
    class: i64,
) -> Result<(), Status> {
    let ok:Option<i64>=sqlx::query_scalar("SELECT c.id FROM school_classes c JOIN service_roster_scopes g ON g.class_id=c.id
        JOIN teacher_profiles t ON t.user_id=c.homeroom_teacher_id JOIN users u ON u.id=t.user_id AND u.account_type='TEACHER' WHERE c.id=$1 AND t.user_id=$2 AND g.service_id=$3 FOR SHARE OF c,g")
        .bind(class).bind(user).bind(service).fetch_optional(db).await.map_err(db_error)?;
    ok.map(|_| ()).ok_or_else(|| {
        Status::permission_denied("담당 교사와 서비스의 학급 열람 승인이 필요합니다.")
    })
}

/// 활성 세션·서비스와 위임 범위를 확인한 뒤 임의 토큰을 발급하고 검증용 해시를 저장한다.
/// 위임은 최대 5분 동안 유효하며 원래 세션이 더 일찍 만료되면 그 시각에 함께 만료된다.
pub(super) async fn issue(
    db: &mut PgConnection,
    hash: &[u8; 32],
    rid: Uuid,
    r: DelegationRequest,
) -> Result<Delegation, Status> {
    let policy = delegation_policy(db, &r.scope, r.class_id).await?;
    let (session,user,session_expiry):(i64,i64,OffsetDateTime)=sqlx::query_as("SELECT s.id,s.user_id,s.expires_at FROM user_sessions s JOIN users u ON u.id=s.user_id
        WHERE s.token_hash=$1 AND s.revoked_at IS NULL AND s.expires_at>statement_timestamp() AND u.status='ACTIVE' FOR UPDATE OF s FOR SHARE OF u")
        .bind(hash.as_slice()).fetch_optional(&mut *db).await.map_err(db_error)?.ok_or_else(||Status::unauthenticated("유효한 세션이 필요합니다."))?;
    let scope_revision:i64=sqlx::query_scalar("SELECT s.roster_scope_revision FROM services s WHERE s.id=$1 AND s.status='ACTIVE' AND EXISTS(
        SELECT FROM service_accounts a JOIN service_account_permissions g ON g.service_account_id=a.id JOIN permissions p ON p.id=g.permission_id
        WHERE a.service_id=s.id AND a.status='ACTIVE' AND p.code=$2 AND p.is_system AND p.is_active AND p.service_id IS NULL) FOR SHARE OF s")
        .bind(r.service_id).bind(format!("service-account.{}",r.scope)).fetch_optional(&mut *db).await.map_err(db_error)?
        .ok_or_else(||Status::permission_denied("서비스에 승인된 작업이 아닙니다."))?;
    if let Some(permission) = policy.user_permission {
        require_global(db, hash, &permission).await?;
    }
    if let Some(class) = r.class_id {
        class_access(db, user, r.service_id, class).await?
    }
    sqlx::query(
        "DELETE FROM user_delegations WHERE session_id=$1 AND expires_at<=statement_timestamp()",
    )
    .bind(session)
    .execute(&mut *db)
    .await
    .map_err(db_error)?;
    let live:i64=sqlx::query_scalar("SELECT count(*) FROM user_delegations WHERE session_id=$1 AND expires_at>statement_timestamp()").bind(session).fetch_one(&mut *db).await.map_err(db_error)?;
    if live >= 32 {
        return Err(Status::resource_exhausted(
            "세션의 활성 위임 한도에 도달했습니다.",
        ));
    }
    let mut bytes = Zeroizing::new([0u8; 32]);
    SysRng
        .try_fill_bytes(&mut *bytes)
        .map_err(|_| Status::internal("위임 토큰 발급 실패"))?;
    let token = format!("sbe_dlg_{}", URL_SAFE_NO_PAD.encode(bytes.as_slice()));
    let digest = Sha256::digest(token.as_bytes());
    let expires:OffsetDateTime=sqlx::query_scalar("INSERT INTO user_delegations(token_hash,session_id,service_id,scope,class_id,scope_revision,expires_at,self_placements)
         VALUES($1,$2,$3,$4,$5,$6,LEAST($7,statement_timestamp()+interval '5 minutes'),$8) RETURNING expires_at")
        .bind(&digest[..]).bind(session).bind(r.service_id).bind(&r.scope).bind(r.class_id).bind(scope_revision).bind(session_expiry)
        .bind(policy.self_placements)
        .fetch_one(&mut *db).await.map_err(db_error)?;
    audit(
        db,
        rid,
        user,
        r.service_id,
        "delegation.issued",
        &r.scope,
        r.class_id,
    )
    .await?;
    Ok(Delegation {
        token,
        expires_at: expires
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(|_| Status::internal("만료 시간 형식 오류"))?,
    })
}

/// 서비스의 권한과 원래 세션, 위임 대상, 현재 업무·학급 권한을 다시 확인한다.
/// 본인 배정 조회가 승인된 범위에는 현재 학급과 요청한 주의 날짜별 학급 배정을 포함할 수 있다.
pub(super) async fn resolve(
    db: &mut PgConnection,
    hash: &[u8; 32],
    rid: Uuid,
    r: &ResolveRequest,
) -> Result<Subject, Status> {
    resolve_with_permission(db, hash, rid, r, None).await
}

/// 위임을 확인하고 필요한 경우 원래 사용자 세션의 전역 권한을 함께 검사한다.
pub(crate) async fn resolve_with_permission(
    db: &mut PgConnection,
    hash: &[u8; 32],
    rid: Uuid,
    r: &ResolveRequest,
    user_permission: Option<&str>,
) -> Result<Subject, Status> {
    let policy = delegation_policy(db, &r.scope, r.class_id).await?;
    if r.week_of.is_some() && !policy.self_placements {
        return Err(Status::invalid_argument(
            "본인 학급 배정 조회에만 날짜를 지정할 수 있습니다.",
        ));
    }
    let account = crate::school_services::require_service_account(db, hash, &r.scope).await?;
    let service = account.service_id;
    if r.token.len() != 51 || !r.token.starts_with("sbe_dlg_") {
        return Err(Status::unauthenticated("유효한 위임 토큰이 필요합니다."));
    }
    let digest = Sha256::digest(r.token.as_bytes());
    // 학급 승인이 바뀌면 발급 시점의 버전이 달라져, 만료 전이라도 기존 학급 위임을 사용할 수 없다.
    let (user,session_hash,is_student):(i64,Vec<u8>,bool)=sqlx::query_as("SELECT s.user_id,s.token_hash,u.account_type='STUDENT' FROM user_delegations d JOIN user_sessions s ON s.id=d.session_id JOIN users u ON u.id=s.user_id
        JOIN services svc ON svc.id=d.service_id WHERE d.token_hash=$1 AND d.service_id=$2 AND d.scope=$3
        AND d.self_placements=$5
        AND d.class_id IS NOT DISTINCT FROM $4 AND (d.class_id IS NULL OR d.scope_revision=svc.roster_scope_revision)
        AND d.expires_at>statement_timestamp() AND s.revoked_at IS NULL AND s.expires_at>statement_timestamp() AND u.status='ACTIVE' FOR SHARE OF s,u")
        .bind(&digest[..]).bind(service).bind(&r.scope).bind(r.class_id).bind(policy.self_placements).fetch_optional(&mut *db).await.map_err(db_error)?
        .ok_or_else(||Status::unauthenticated("현재 작업에 유효한 위임 토큰이 필요합니다."))?;
    let session_hash = session_hash
        .try_into()
        .map_err(|_| Status::internal("세션 검증 실패"))?;
    if let Some(permission) = policy.user_permission {
        require_global(db, &session_hash, &permission).await?;
    }
    if let Some(permission) = user_permission {
        require_global(db, &session_hash, permission).await?;
    }
    let mut class_id = r.class_id;
    if let Some(class) = class_id {
        class_access(db, user, service, class).await?
    }
    if policy.self_placements {
        class_id=sqlx::query_scalar("SELECT p.class_id FROM enrollments e JOIN academic_years y ON y.year=e.academic_year
            CROSS JOIN LATERAL (SELECT class_id,status FROM academic_effective_placements h WHERE h.enrollment_id=e.id
              AND known_since<=(now() AT TIME ZONE 'Asia/Seoul')::date ORDER BY known_since DESC,slot DESC LIMIT 1) p
            WHERE e.student_id=$1 AND (now() AT TIME ZONE 'Asia/Seoul')::date BETWEEN y.start_date AND y.end_date
              AND p.status='ENROLLED' AND p.class_id IS NOT NULL ORDER BY y.start_date DESC,e.id LIMIT 1")
            .bind(user).fetch_optional(&mut *db).await.map_err(db_error)?;
    }
    sqlx::query("INSERT INTO audit_logs(request_id,actor_type,actor_user_id,actor_service_account_id,service_id,event_type,action,resource_type,resource_id,result)
        VALUES($1,'SERVICE',$2,$3,$4,'ACCESS','delegation.used',$5,$6,'SUCCESS')")
        .bind(rid.to_string()).bind(user).bind(account.account_id).bind(service).bind(&r.scope).bind(class_id.map(|v|v.to_string())).execute(&mut *db).await.map_err(db_error)?;
    let days = if let Some(raw) = &r.week_of {
        let date = time::Date::parse(
            raw,
            time::macros::format_description!("[year]-[month]-[day]"),
        )
        .map_err(|_| Status::invalid_argument("날짜 형식은 YYYY-MM-DD입니다."))?;
        let items: Vec<(time::Date, Option<i64>)> = sqlx::query_as(include_str!("week.sql"))
            .bind(user)
            .bind(date)
            .fetch_all(db)
            .await
            .map_err(db_error)?;
        items
            .into_iter()
            .map(|(date, class_id)| DayClass {
                date: date.to_string(),
                class_id,
            })
            .collect()
    } else {
        Vec::new()
    };
    Ok(Subject {
        user_id: user,
        service_id: service,
        class_id,
        days,
        is_student: Some(is_student),
    })
}
