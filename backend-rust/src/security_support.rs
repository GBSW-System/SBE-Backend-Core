//! 호출자의 Bearer 헤더에서 세션을 찾고, 업무 트랜잭션에서 코어 전역 권한을 확인할 때 공유하는 함수들이다.

use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use tonic::{Status, metadata::MetadataMap};

/// 단 하나의 authorization 헤더에서 Bearer 토큰을 읽어 DB 조회용 SHA-256 해시를 반환한다. 중복 헤더, 빈 토큰 또는 잘못된 형식은 인증 오류다.
pub(crate) fn bearer_hash(metadata: &MetadataMap) -> Result<[u8; 32], Status> {
    let values = metadata.get_all("authorization");
    let mut values = values.iter();
    let token = values
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_graphic() && b != b','));
    match (token, values.next()) {
        (Some(value), None) => Ok(Sha256::digest(value.as_bytes()).into()),
        _ => Err(Status::unauthenticated("유효한 세션 토큰이 필요합니다.")),
    }
}

const ACTOR: &str = include_str!("access_admin/actor.sql");
const LOCKED_ACTOR: &str = concat!(include_str!("access_admin/actor.sql"), " FOR SHARE OF s,u");

async fn check_actor(
    db: &mut PgConnection,
    hash: &[u8; 32],
    permission: &str,
    query: &'static str,
) -> Result<(i64, bool), Status> {
    sqlx::query_as(query)
        .bind(hash.as_slice())
        .bind(permission)
        .fetch_optional(db)
        .await
        .map_err(|e| {
            crate::telemetry::log_db_error("global_permission", None, None, &e);
            Status::internal("권한을 확인할 수 없습니다.")
        })?
        .ok_or_else(|| Status::unauthenticated("유효한 세션이 아닙니다."))
}

/// 미인증·권한 부족 요청을 공용 잠금 전에 거른다. 정상 요청은 잠금 후 새 스냅샷에서 재검사한다.
pub(crate) async fn preauthorize(
    db: &mut PgConnection,
    hash: &[u8; 32],
    permission: Option<&str>,
) -> Result<(), Status> {
    let (_, allowed) = check_actor(db, hash, permission.unwrap_or(""), ACTOR).await?;
    if permission.is_some() && !allowed {
        return Err(Status::permission_denied(
            "이 작업에 필요한 권한이 없습니다.",
        ));
    }
    Ok(())
}

pub(crate) async fn require_permanent_manager(
    db: &mut PgConnection,
    actor: i64,
) -> Result<(), Status> {
    let allowed: bool = sqlx::query_scalar(include_str!("access_admin/permanent_manager.sql"))
        .bind(actor)
        .fetch_one(db)
        .await
        .map_err(|e| {
            crate::telemetry::log_db_error("manager_delegation", None, None, &e);
            Status::internal("위임 범위를 확인할 수 없습니다.")
        })?;
    if !allowed {
        return Err(Status::permission_denied(
            "영구 접근 관리자 권한이 필요한 변경입니다.",
        ));
    }
    Ok(())
}

/// 업무 트랜잭션의 연결에서 세션의 사용자 ID와 전역 권한의 최종 허용 여부를 함께 읽는다.
/// 관리자가 동시에 권한을 회수하면 먼저 잠금을 얻은 변경이 끝난 뒤 현재 권한으로 판정한다.
/// 세션이 무효하면 인증 오류를 반환한다.
pub(crate) async fn global_actor(
    db: &mut PgConnection,
    hash: &[u8; 32],
    permission: &str,
) -> Result<(i64, bool), Status> {
    preauthorize(db, hash, None).await?;
    actor_after_precheck(db, hash, permission, false).await
}

/// 사전 인증을 통과한 요청만 공유 권한 행을 잠근 뒤 현재 권한과 세션을 다시 확인한다.
pub(crate) async fn actor_after_precheck(
    db: &mut PgConnection,
    hash: &[u8; 32],
    permission: &str,
    exclusive: bool,
) -> Result<(i64, bool), Status> {
    let db_error = |error| {
        crate::telemetry::log_db_error("global_permission", None, None, &error);
        Status::internal("권한을 확인할 수 없습니다.")
    };
    sqlx::query(if exclusive {
        "SELECT id FROM permissions WHERE code='core.access.manage' AND service_id IS NULL AND is_system FOR NO KEY UPDATE"
    } else {
        "SELECT id FROM permissions WHERE code='core.access.manage' AND service_id IS NULL AND is_system FOR SHARE"
    })
        .fetch_one(&mut *db).await.map_err(db_error)?;
    check_actor(db, hash, permission, LOCKED_ACTOR).await
}

/// 세션이 유효하고 지정한 전역 권한도 허용될 때만 작업자 ID를 반환한다. 로그인했더라도 해당 권한이 없으면 PermissionDenied가 된다.
pub(crate) async fn require_global(
    db: &mut PgConnection,
    hash: &[u8; 32],
    permission: &str,
) -> Result<i64, Status> {
    preauthorize(db, hash, Some(permission)).await?;
    let (user_id, allowed) = actor_after_precheck(db, hash, permission, false).await?;
    if allowed {
        Ok(user_id)
    } else {
        Err(Status::permission_denied(
            "이 작업에 필요한 권한이 없습니다.",
        ))
    }
}
