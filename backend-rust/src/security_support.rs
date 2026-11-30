use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use tonic::{Status, metadata::MetadataMap};

pub(crate) fn bearer_hash(metadata: &MetadataMap) -> Result<[u8; 32], Status> {
    let values = metadata.get_all("authorization");
    let mut values = values.iter();
    let token = values
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_graphic()));
    match (token, values.next()) {
        (Some(value), None) => Ok(Sha256::digest(value.as_bytes()).into()),
        _ => Err(Status::unauthenticated("유효한 세션 토큰이 필요합니다.")),
    }
}

// 호출자의 세션과 권한을 업무 트랜잭션 안에서 검사한다. 관리자가 동시에 권한을
// 회수하면 먼저 잠금을 얻은 변경이 끝난 뒤 현재 권한으로 판정한다.
pub(crate) async fn global_actor(
    db: &mut PgConnection,
    hash: &[u8; 32],
    permission: &str,
) -> Result<(i64, bool), Status> {
    let db_error = |error| {
        crate::telemetry::log_db_error("global_permission", None, None, &error);
        Status::internal("권한을 확인할 수 없습니다.")
    };
    sqlx::query("SELECT id FROM permissions WHERE code = 'core.access.manage' AND service_id IS NULL AND is_system FOR SHARE")
        .fetch_one(&mut *db).await.map_err(db_error)?;
    sqlx::query_as(include_str!("access_admin/actor.sql"))
        .bind(hash.as_slice())
        .bind(permission)
        .fetch_optional(db)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Status::unauthenticated("유효한 세션이 아닙니다."))
}

pub(crate) async fn require_global(
    db: &mut PgConnection,
    hash: &[u8; 32],
    permission: &str,
) -> Result<i64, Status> {
    let (user_id, allowed) = global_actor(db, hash, permission).await?;
    if allowed {
        Ok(user_id)
    } else {
        Err(Status::permission_denied(
            "이 작업에 필요한 권한이 없습니다.",
        ))
    }
}
