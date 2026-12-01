//! 사용자 정의 역할·권한과 역할별 권한 연결을 관리하고, 사용자가 가진 권한의 출처와 최종 효과를 조회한다.

use super::*;
use sqlx::{Row, postgres::PgRow};

/// 목록 종류의 정수 값을 역할 또는 권한으로 해석하고 미지정·알 수 없는 종류를 거부한다.
fn kind(v: i32) -> Result<CatalogKind, Status> {
    match CatalogKind::try_from(v) {
        Ok(k @ (CatalogKind::Role | CatalogKind::Permission)) => Ok(k),
        _ => Err(invalid()),
    }
}
/// 역할 또는 권한 행을 공통 목록 항목으로 바꾸어 서비스 범위와 리비전을 함께 전달한다.
fn entry(r: PgRow) -> CatalogEntry {
    CatalogEntry {
        id: r.get("id"),
        code: r.get("code"),
        name: r.get("name"),
        active: r.get("is_active"),
        system: r.get("is_system"),
        service_id: r.get("service_id"),
        revision: r.get("revision"),
    }
}
/// 지정한 종류의 테이블에서 해당 ID의 정의 한 건을 읽는다. 역할에는 서비스 ID가 없다.
async fn get(conn: &mut PgConnection, k: CatalogKind, target: i64) -> Result<CatalogEntry, Status> {
    sqlx::query(if k==CatalogKind::Role { "SELECT id,code,name,is_active,is_system,NULL::bigint AS service_id,revision FROM roles WHERE id=$1" } else { "SELECT id,code,name,is_active,is_system,service_id,revision FROM permissions WHERE id=$1" })
        .bind(id(target)?)
        .fetch_optional(conn)
        .await
        .map_err(db_err)?
        .map(entry)
        .ok_or_else(missing)
}
/// 접근 관리 권한을 확인한 뒤 역할이나 권한 정의를 ID 커서 이후부터 조회한다.
pub(super) async fn list_catalog(
    d: &AccountDirectory,
    req: Request<CatalogQuery>,
) -> Result<Response<CatalogPage>, Status> {
    let mut s = d.session(&req, Some(ACCESS), false).await?;
    let q = req.into_inner();
    let query = if kind(q.kind)? == CatalogKind::Role {
        "SELECT id,code,name,is_active,is_system,NULL::bigint AS service_id,revision FROM roles
         WHERE id>$1 ORDER BY id LIMIT 21"
    } else {
        "SELECT id,code,name,is_active,is_system,service_id,revision FROM permissions
         WHERE id>$1 ORDER BY id LIMIT 21"
    };
    let rows = sqlx::query(query)
        .bind(after(q.after_id)?)
        .fetch_all(&mut *s.tx)
        .await
        .map_err(db_err)?;
    s.finish(catalog_page(rows)).await
}

/// 서비스 존재 여부를 확인하고 해당 서비스 ID에 귀속된 권한만 활성·비활성 여부와 함께 페이지로 반환한다.
pub(super) async fn list_service_permissions(
    d: &AccountDirectory,
    req: Request<ServicePermissionsQuery>,
) -> Result<Response<CatalogPage>, Status> {
    let mut s = d.session(&req, Some(ACCESS), false).await?;
    let q = req.into_inner();
    let service = id(q.service_id)?;
    let cursor = after(q.after_id)?;
    sqlx::query("SELECT id FROM services WHERE id=$1 FOR KEY SHARE")
        .bind(service)
        .fetch_optional(&mut *s.tx)
        .await
        .map_err(db_err)?
        .ok_or_else(missing)?;
    let rows = sqlx::query(
        "SELECT id,code,name,is_active,is_system,service_id,revision FROM permissions
         WHERE service_id=$1 AND id>$2 ORDER BY id LIMIT 21",
    )
    .bind(service)
    .bind(cursor)
    .fetch_all(&mut *s.tx)
    .await
    .map_err(db_err)?;
    s.finish(catalog_page(rows)).await
}

/// DB 행을 역할·권한 응답으로 변환하고 다음 페이지가 있으면 마지막 ID를 커서에 넣는다.
fn catalog_page(rows: Vec<PgRow>) -> CatalogPage {
    let mut items = rows.into_iter().map(entry).collect();
    let next_after_id = page(&mut items, |r| r.id);
    CatalogPage {
        items,
        next_after_id,
    }
}
/// 접근 관리자에게 주어진 종류와 식별자에 해당하는 정의 한 건을 반환한다.
pub(super) async fn get_catalog(
    d: &AccountDirectory,
    req: Request<CatalogTarget>,
) -> Result<Response<CatalogEntry>, Status> {
    let mut s = d.session(&req, Some(ACCESS), false).await?;
    let q = req.into_inner();
    let item = get(&mut s.tx, kind(q.kind)?, q.id).await?;
    s.finish(item).await
}
/// 역할·권한 코드의 길이와 문자 규칙, 해당 서비스의 네임스페이스를 검사해 시스템 또는 다른 서비스의 코드를 사칭할 수 없게 한다.
fn valid_code(code: &str, k: CatalogKind, service: Option<i64>) -> bool {
    let max = if k == CatalogKind::Role { 64 } else { 128 };
    !code.is_empty()
        && code.len() <= max
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
        && code.as_bytes()[0].is_ascii_lowercase()
        && !code.starts_with("core.")
        && !code.starts_with("service-account.")
        && match service {
            None => !code.starts_with("service."),
            Some(id) => {
                k == CatalogKind::Permission
                    && code
                        .strip_prefix(&format!("service.{id}."))
                        .is_some_and(|suffix| !suffix.is_empty())
            }
        }
}
/// 사용자 정의 역할·권한을 등록하거나 기대 리비전에 맞는 기존 정의를 수정하고 감사 기록을 남긴다. 시스템 정의의 수정은 거부한다.
pub(super) async fn save_catalog(
    d: &AccountDirectory,
    req: Request<CatalogChange>,
) -> Result<Response<CatalogEntry>, Status> {
    let mut s = d.session(&req, Some(ACCESS), true).await?;
    crate::security_support::require_permanent_manager(&mut s.tx, s.actor).await?;
    let q = req.into_inner();
    let k = kind(q.kind)?;
    if q.name.as_ref().is_some_and(|n| !valid_text(n, 100)) {
        return Err(invalid());
    }
    let target = if let Some(target) = q.id {
        if q.code.is_some() || q.service_id.is_some() || (q.name.is_none() && q.active.is_none()) {
            return Err(invalid());
        }
        let prev = get(&mut s.tx, k, target).await?;
        if prev.system {
            return Err(denied());
        }
        if prev.revision != revision(q.expected_revision)? {
            return Err(conflict());
        }
        let query = if k == CatalogKind::Role {
            "UPDATE roles SET name=coalesce($2,name),is_active=coalesce($3,is_active),revision=revision+1 WHERE id=$1"
        } else {
            "UPDATE permissions SET name=coalesce($2,name),is_active=coalesce($3,is_active),revision=revision+1 WHERE id=$1"
        };
        sqlx::query(query)
            .bind(target)
            .bind(q.name)
            .bind(q.active)
            .execute(&mut *s.tx)
            .await
            .map_err(db_err)?;
        target
    } else {
        if q.expected_revision.is_some() {
            return Err(invalid());
        }
        let code = q.code.ok_or_else(invalid)?;
        let name = q.name.ok_or_else(invalid)?;
        let service = q.service_id.map(id).transpose()?;
        if !valid_code(&code, k, service) {
            return Err(invalid());
        }
        if k == CatalogKind::Role {
            sqlx::query_scalar(
                "INSERT INTO roles(code,name,is_active) VALUES($1,$2,$3) RETURNING id",
            )
            .bind(code)
            .bind(name)
            .bind(q.active.unwrap_or(true))
            .fetch_one(&mut *s.tx)
            .await
            .map_err(db_err)?
        } else {
            sqlx::query_scalar("INSERT INTO permissions(code,name,is_active,service_id) VALUES($1,$2,$3,$4) RETURNING id")
              .bind(code).bind(name).bind(q.active.unwrap_or(true)).bind(service).fetch_one(&mut *s.tx).await.map_err(db_err)?
        }
    };
    let item = get(&mut s.tx, k, target).await?;
    s.log(
        if q.id.is_none() { "CREATE" } else { "EDIT" },
        "catalog.saved",
        if k == CatalogKind::Role {
            "role"
        } else {
            "permission"
        },
        target,
    )
    .await?;
    s.finish(item).await
}
/// 역할 리비전을 확인한 뒤 연결을 생성·삭제한다. 행이 실제로 변경될 때만 역할 리비전과 감사 이력을 갱신한다.
pub(super) async fn bind_role_permission(
    d: &AccountDirectory,
    req: Request<RoleBinding>,
) -> Result<Response<CatalogEntry>, Status> {
    let mut s = d.session(&req, Some(ACCESS), true).await?;
    crate::security_support::require_permanent_manager(&mut s.tx, s.actor).await?;
    let q = req.into_inner();
    let role = get(&mut s.tx, CatalogKind::Role, q.role_id).await?;
    let permission = get(&mut s.tx, CatalogKind::Permission, q.permission_id).await?;
    if role.system {
        return Err(denied());
    }
    if role.revision != revision(q.expected_revision)? {
        return Err(conflict());
    }
    let assign = q.assigned.ok_or_else(invalid)?;
    if assign
        && (!role.active || !permission.active || permission.code.starts_with("service-account."))
    {
        return Err(Status::failed_precondition(
            "연결할 수 없는 역할 또는 권한입니다.",
        ));
    }
    let query = if assign {
        "INSERT INTO role_permissions(role_id,permission_id) VALUES($1,$2) ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM role_permissions WHERE role_id=$1 AND permission_id=$2"
    };
    let n = sqlx::query(query)
        .bind(role.id)
        .bind(permission.id)
        .execute(&mut *s.tx)
        .await
        .map_err(db_err)?
        .rows_affected();
    if n > 0 {
        sqlx::query("UPDATE roles SET revision=revision+1 WHERE id=$1")
            .bind(role.id)
            .execute(&mut *s.tx)
            .await
            .map_err(db_err)?;
        sqlx::query("INSERT INTO audit_logs(request_id,actor_type,actor_user_id,event_type,action,resource_type,resource_id,result,data)
          VALUES ($1,'USER',$2,'CHANGE',$3,'role',$4,'SUCCESS',jsonb_build_object('permissionId',$5::bigint))")
          .bind(s.request_id.to_string()).bind(s.actor).bind(if assign {"role.permission_added"} else {"role.permission_removed"}).bind(role.id.to_string()).bind(permission.id).execute(&mut *s.tx).await.map_err(db_err)?;
    }
    let item = get(&mut s.tx, CatalogKind::Role, role.id).await?;
    s.finish(item).await
}
/// 요청자가 지정한 역할에 연결된 권한 정의만 권한 ID 순서로 반환한다.
pub(super) async fn list_role_permissions(
    d: &AccountDirectory,
    req: Request<RolePageRequest>,
) -> Result<Response<CatalogPage>, Status> {
    let mut s = d.session(&req, Some(ACCESS), false).await?;
    let q = req.into_inner();
    get(&mut s.tx, CatalogKind::Role, q.role_id).await?;
    let mut items=sqlx::query("SELECT p.id,p.code,p.name,p.is_active,p.is_system,p.service_id,p.revision FROM role_permissions rp JOIN permissions p ON p.id=rp.permission_id WHERE rp.role_id=$1 AND p.id>$2 ORDER BY p.id LIMIT 21")
        .bind(q.role_id).bind(after(q.after_id)?).fetch_all(&mut *s.tx).await.map_err(db_err)?.into_iter().map(entry).collect();
    let next_after_id = page(&mut items, |r| r.id);
    s.finish(CatalogPage {
        items,
        next_after_id,
    })
    .await
}
/// 활성 계정의 유효기간 내 역할 권한과 직접 지정을 함께 계산한다. 직접 ALLOW·DENY가 역할 상속보다 우선한다.
pub(super) async fn effective_permissions(
    d: &AccountDirectory,
    req: Request<UserPageRequest>,
) -> Result<Response<EffectivePage>, Status> {
    let mut s = d
        .session(&req, req.get_ref().user_id.map(|_| ACCESS), false)
        .await?;
    let q = req.into_inner();
    let target = id(q.user_id.unwrap_or(s.actor))?;
    let active: bool = sqlx::query_scalar("SELECT status='ACTIVE' FROM users WHERE id=$1")
        .bind(target)
        .fetch_optional(&mut *s.tx)
        .await
        .map_err(db_err)?
        .ok_or_else(missing)?;
    if !active {
        return s.finish(EffectivePage::default()).await;
    }
    let mut items=sqlx::query("WITH inherited AS (
        SELECT rp.permission_id,CASE WHEN count(ur.expires_at)=count(*) THEN max(ur.expires_at) END AS expires_at
        FROM user_roles ur JOIN roles r ON r.id=ur.role_id AND r.is_active JOIN role_permissions rp ON rp.role_id=r.id
        WHERE ur.user_id=$1 AND ur.assigned_at<=statement_timestamp() AND (ur.expires_at IS NULL OR ur.expires_at>statement_timestamp()) GROUP BY rp.permission_id)
        SELECT p.id,p.code,p.service_id,coalesce(up.effect::text,'ALLOW') AS effect,CASE WHEN up.user_id IS NULL THEN 'ROLE' ELSE 'USER' END AS source,
         extract(epoch FROM CASE WHEN up.user_id IS NULL THEN i.expires_at ELSE up.expires_at END)::bigint AS expires_at
        FROM permissions p LEFT JOIN inherited i ON i.permission_id=p.id LEFT JOIN user_permissions up ON up.permission_id=p.id AND up.user_id=$1 AND up.assigned_at<=statement_timestamp() AND (up.expires_at IS NULL OR up.expires_at>statement_timestamp())
        WHERE p.is_active AND p.id>$2 AND (up.user_id IS NOT NULL OR i.permission_id IS NOT NULL) ORDER BY p.id LIMIT 21")
        .bind(target).bind(after(q.after_id)?).fetch_all(&mut *s.tx).await.map_err(db_err)?.into_iter().map(|r|EffectivePermission{id:r.get("id"),code:r.get("code"),service_id:r.get("service_id"),effect:r.get("effect"),source:r.get("source"),expires_at:r.get("expires_at")}).collect();
    let next_after_id = page(&mut items, |r| r.id);
    s.finish(EffectivePage {
        items,
        next_after_id,
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 사용자 정의 권한이 시스템 예약 이름이나 다른 서비스의 접두사를 사용할 수 없는지 코드 검증 함수를 검사한다.
    #[test]
    fn custom_permission_names_cannot_claim_system_or_other_service_names() {
        assert!(valid_code(
            "service.12.roster",
            CatalogKind::Permission,
            Some(12)
        ));
        for code in [
            "core.access.manage",
            "service-account.jobs.schedule",
            "service.15.roster",
            "service.12.",
            "CORE.academic",
        ] {
            assert!(!valid_code(code, CatalogKind::Permission, Some(12)));
        }
        assert!(!valid_code(
            "service.12.roster",
            CatalogKind::Permission,
            None
        ));
    }
}
