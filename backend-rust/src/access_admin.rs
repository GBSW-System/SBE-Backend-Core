//! 관리자가 사용자에게 역할·직접 권한을 부여하거나 회수하고, 실제 변경을 감사 기록으로 남기는 gRPC 서비스다.

use crate::database::Database;
use crate::rpc::security::{
    AccessAuditEntry, ListAccessAuditRequest, ListAccessAuditResponse, PermissionOverride,
    SetUserPermissionRequest, SetUserRoleRequest,
    access_administration_server::AccessAdministration,
};
use crate::{security_support::bearer_hash, telemetry};
use sqlx::{PgConnection, Postgres, Row, Transaction};
use time::OffsetDateTime;
use tonic::{Request, Response, Status};
use uuid::Uuid;

const MANAGE: &str = "core.access.manage";
const AUDIT_READ: &str = "core.access.audit.read";
const PAGE_SIZE: usize = 20;

/// 권한을 변경하는 트랜잭션과 감사 목록 조회에 사용할 DB 핸들을 보관한다.
pub(crate) struct AccessAdminHandler {
    db: Database,
}

/// 역할의 부여·회수와 직접 권한의 허용·거부·해제를 구분해 처리할 변경 요청이다.
#[derive(Clone, Copy)]
enum Change {
    Role { id: i64, assigned: bool },
    Permission { id: i64, effect: PermissionOverride },
}

impl Change {
    /// 변경 내용을 감사 이벤트 이름, 대상 자원 종류, 대상 ID로 바꾼다.
    fn audit_fields(self) -> Result<(&'static str, &'static str, i64), Status> {
        match self {
            Self::Role { id, assigned } => Ok((
                if assigned {
                    "role.granted"
                } else {
                    "role.revoked"
                },
                "role",
                id,
            )),
            Self::Permission { id, effect } => {
                let action = match effect {
                    PermissionOverride::Allow => "permission.allowed",
                    PermissionOverride::Deny => "permission.denied",
                    PermissionOverride::Clear => "permission.cleared",
                    _ => return Err(Status::invalid_argument("권한 효과를 지정하세요.")),
                };
                Ok((action, "permission", id))
            }
        }
    }
}

impl AccessAdminHandler {
    /// 역할·권한 변경과 감사 조회에 공통으로 사용할 연결 풀을 받는다.
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }

    // 관리 권한 회수와 다른 관리자의 변경 요청이 경합하면, 잠금을 얻은 뒤 권한을 다시 읽는다.
    /// 관리 권한의 변경과 경합하는 요청을 잠금으로 조정한 뒤 세션과 요청한 권한을 확인해 트랜잭션 및 작업자 ID를 반환한다.
    async fn authorized_transaction(
        &self,
        hash: &[u8; 32],
        capability: &str,
        request_id: Uuid,
    ) -> Result<(Transaction<'_, Postgres>, i64), Status> {
        let db_error = |e| db_status(e, request_id);
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        crate::security_support::preauthorize(&mut tx, hash, Some(capability)).await?;
        let lock = if capability == MANAGE {
            "SELECT id FROM permissions WHERE code = 'core.access.manage' AND service_id IS NULL AND is_system FOR NO KEY UPDATE"
        } else {
            "SELECT id FROM permissions WHERE code = 'core.access.manage' AND service_id IS NULL AND is_system FOR SHARE"
        };
        sqlx::query(lock)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
        let (actor, allowed): (i64, bool) = sqlx::query_as(concat!(
            include_str!("access_admin/actor.sql"),
            " FOR SHARE OF s,u"
        ))
        .bind(hash.as_slice())
        .bind(capability)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Status::unauthenticated("유효한 세션이 아닙니다."))?;
        if !allowed {
            return Err(Status::permission_denied(
                "권한 관리 또는 감사 조회 권한이 없습니다.",
            ));
        }
        Ok((tx, actor))
    }

    /// 대상 사용자와 역할·권한, 만료 시각을 검증하고 실제 변경분과 감사 로그를 함께 커밋한다.
    async fn apply(
        &self,
        hash: &[u8; 32],
        request_id: Uuid,
        user_id: i64,
        change: Change,
        expires_at_unix_seconds: Option<i64>,
    ) -> Result<Response<()>, Status> {
        let (action, resource_type, resource_id) = change.audit_fields()?;
        if user_id <= 0 || resource_id <= 0 {
            return Err(Status::invalid_argument("대상 ID는 양수여야 합니다."));
        }

        let db_error = |e| db_status(e, request_id);
        let (mut tx, actor) = self
            .authorized_transaction(hash, MANAGE, request_id)
            .await?;
        sqlx::query("SELECT id FROM users WHERE id = $1 FOR KEY SHARE")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or_else(|| Status::not_found("사용자를 찾을 수 없습니다."))?;
        let (lookup, granting) = match change {
            Change::Role { assigned, .. } => (
                "SELECT is_active FROM roles WHERE id = $1 FOR SHARE",
                assigned,
            ),
            Change::Permission { effect, .. } => (
                "SELECT is_active FROM permissions WHERE id = $1 FOR SHARE",
                effect != PermissionOverride::Clear,
            ),
        };
        let active: bool = sqlx::query_scalar(lookup)
            .bind(resource_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or_else(|| Status::not_found("역할 또는 권한을 찾을 수 없습니다."))?;
        if granting && !active {
            return Err(Status::failed_precondition("비활성 역할 또는 권한입니다."));
        }

        let expires_at = expires_at_unix_seconds
            .map(|value| {
                OffsetDateTime::from_unix_timestamp(value)
                    .ok()
                    .filter(|date| {
                        granting && *date > OffsetDateTime::now_utc() && value <= 253402300799
                    })
                    .ok_or_else(|| {
                        Status::invalid_argument(
                            "만료 시각은 미래여야 하며 권한 부여 시에만 설정할 수 있습니다.",
                        )
                    })
            })
            .transpose()?;
        // 영구 권한, 관리 권한 자체, 회수·거부에는 영구 관리자가 필요하다.
        let adds = matches!(
            change,
            Change::Role { assigned: true, .. }
                | Change::Permission {
                    effect: PermissionOverride::Allow,
                    ..
                }
        );
        let sensitive:bool=sqlx::query_scalar(if resource_type=="role" {
            "SELECT EXISTS(SELECT FROM role_permissions rp JOIN permissions p ON p.id=rp.permission_id WHERE rp.role_id=$1 AND p.code='core.access.manage' AND p.service_id IS NULL)"
        } else { "SELECT code='core.access.manage' AND service_id IS NULL FROM permissions WHERE id=$1" })
            .bind(resource_id).fetch_one(&mut *tx).await.map_err(db_error)?;
        if !adds || sensitive || expires_at.is_none() {
            crate::security_support::require_permanent_manager(&mut tx, actor).await?;
        } else {
            // 임시 관리자는 자신의 위임 기간 안에서만 일반 역할·권한을 부여한다.
            let valid:bool=sqlx::query_scalar("SELECT EXISTS (SELECT FROM permissions p
                LEFT JOIN user_permissions up ON up.permission_id=p.id AND up.user_id=$1 AND up.assigned_at<=statement_timestamp() AND (up.expires_at IS NULL OR up.expires_at>statement_timestamp())
                WHERE p.code='core.access.manage' AND p.service_id IS NULL AND p.is_active AND p.is_system
                  AND CASE WHEN up.user_id IS NOT NULL THEN up.effect='ALLOW' AND (up.expires_at IS NULL OR up.expires_at >= $2)
                  ELSE EXISTS (SELECT FROM user_roles ur JOIN roles r ON r.id=ur.role_id AND r.is_active
                    JOIN role_permissions rp ON rp.role_id=r.id AND rp.permission_id=p.id WHERE ur.user_id=$1 AND ur.assigned_at<=statement_timestamp() AND (ur.expires_at IS NULL OR ur.expires_at >= $2)) END)")
                .bind(actor).bind(expires_at).fetch_one(&mut *tx).await.map_err(db_error)?;
            if !valid {
                return Err(Status::permission_denied(
                    "관리 권한의 위임 기간을 초과합니다.",
                ));
            }
        }
        let changed = match change {
            Change::Role { id, assigned } => {
                set_role(&mut tx, user_id, id, actor, assigned, expires_at).await
            }
            Change::Permission { id, effect } => {
                set_permission(&mut tx, user_id, id, actor, effect, expires_at).await
            }
        }
        .map_err(db_error)?;

        // 같은 요청을 다시 보내도 실질적 변경 한 건에 감사 행 한 개만 생긴다.
        if changed {
            sqlx::query(
                "INSERT INTO audit_logs (request_id, actor_type, actor_user_id, event_type, action,
                            resource_type, resource_id, result, data)
                 VALUES ($1, 'USER', $2, 'ADMINISTRATIVE', $3, $4, $5, 'SUCCESS',
                         jsonb_strip_nulls(jsonb_build_object('user_id', $6::bigint,'expires_at_unix_seconds',$7::bigint)))",
            )
            .bind(request_id.to_string())
            .bind(actor)
            .bind(action)
            .bind(resource_type)
            .bind(resource_id.to_string())
            .bind(user_id)
            .bind(expires_at_unix_seconds)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(()))
    }
}

/// DB 제약에 어긋나는 만료 시각을 입력 오류로 돌려주고 예기치 않은 DB 실패에는 요청 ID를 남긴다.
fn db_status(e: sqlx::Error, request_id: Uuid) -> Status {
    if e.as_database_error().is_some_and(|error| {
        error.code().as_deref() == Some("23514")
            && matches!(
                error.constraint(),
                Some("user_roles_check" | "user_permissions_check")
            )
    }) {
        return Status::invalid_argument("권한 부여 시각보다 늦은 만료 시각을 지정하세요.");
    }
    telemetry::log_db_error("access.administration", None, Some(request_id), &e);
    Status::internal("권한 관리 요청을 처리할 수 없습니다.")
}

/// 역할을 추가·연장·회수한다. 실제로 행이 바뀌었는지 반환해 재시도가 감사 기록을 중복 생성하지 않게 한다.
async fn set_role(
    db: &mut PgConnection,
    user: i64,
    role: i64,
    actor: i64,
    assigned: bool,
    expires_at: Option<OffsetDateTime>,
) -> Result<bool, sqlx::Error> {
    let result = if assigned {
        // 이미 유효한 역할은 기존 부여 시각과 만료일을 보존한다.
        sqlx::query("INSERT INTO user_roles (user_id, role_id, assigned_by, expires_at) VALUES ($1,$2,$3,$4)
            ON CONFLICT (user_id, role_id) DO UPDATE SET assigned_by = EXCLUDED.assigned_by,
                assigned_at = EXCLUDED.assigned_at, expires_at = EXCLUDED.expires_at
            WHERE (EXCLUDED.expires_at IS NOT NULL AND user_roles.expires_at IS DISTINCT FROM EXCLUDED.expires_at) OR user_roles.expires_at <= statement_timestamp() OR user_roles.assigned_at > statement_timestamp()")
            .bind(user).bind(role).bind(actor).bind(expires_at).execute(db).await?
    } else {
        sqlx::query("DELETE FROM user_roles WHERE user_id = $1 AND role_id = $2")
            .bind(user)
            .bind(role)
            .execute(db)
            .await?
    };
    Ok(result.rows_affected() > 0)
}

/// 직접 권한을 허용·거부·해제하고 실제 변경 여부를 반환한다. 직접 지정을 해제하면 역할에서 상속한 권한이 다시 판정에 쓰인다.
async fn set_permission(
    db: &mut PgConnection,
    user: i64,
    permission: i64,
    actor: i64,
    effect: PermissionOverride,
    expires_at: Option<OffsetDateTime>,
) -> Result<bool, sqlx::Error> {
    let result = if effect == PermissionOverride::Clear {
        // CLEAR는 직접 지정을 제거하므로 역할로 받은 권한이 다시 적용될 수 있다.
        sqlx::query("DELETE FROM user_permissions WHERE user_id = $1 AND permission_id = $2")
            .bind(user)
            .bind(permission)
            .execute(db)
            .await?
    } else {
        let effect = if effect == PermissionOverride::Allow {
            "ALLOW"
        } else {
            "DENY"
        };
        sqlx::query("INSERT INTO user_permissions (user_id, permission_id, assigned_by, effect, expires_at)
            VALUES ($1,$2,$3,$4::user_permissions_effect_type,$5)
            ON CONFLICT (user_id, permission_id) DO UPDATE SET effect = EXCLUDED.effect,
                assigned_by = EXCLUDED.assigned_by, assigned_at = EXCLUDED.assigned_at, expires_at = EXCLUDED.expires_at
            WHERE (EXCLUDED.expires_at IS NOT NULL AND user_permissions.expires_at IS DISTINCT FROM EXCLUDED.expires_at) OR user_permissions.effect <> EXCLUDED.effect OR user_permissions.expires_at <= statement_timestamp()
               OR user_permissions.assigned_at > statement_timestamp()")
            .bind(user).bind(permission).bind(actor).bind(effect).bind(expires_at).execute(db).await?
    };
    Ok(result.rows_affected() > 0)
}

#[tonic::async_trait]
impl AccessAdministration for AccessAdminHandler {
    /// 관리자 세션을 확인할 수 있는 해시와 요청 ID를 추출해 대상 사용자의 역할 배정을 변경한다.
    async fn set_user_role(
        &self,
        request: Request<SetUserRoleRequest>,
    ) -> Result<Response<()>, Status> {
        let hash = bearer_hash(request.metadata())?;
        let request_id = telemetry::request_id(request.metadata());
        let input = request.into_inner();
        let assigned = input
            .assigned
            .ok_or_else(|| Status::invalid_argument("assigned가 필요합니다."))?;
        self.apply(
            &hash,
            request_id,
            input.user_id,
            Change::Role {
                id: input.role_id,
                assigned,
            },
            input.expires_at_unix_seconds,
        )
        .await
    }

    /// 요청의 권한 효과를 확인하고 대상 사용자에게 직접 부여된 권한을 갱신한다.
    async fn set_user_permission(
        &self,
        request: Request<SetUserPermissionRequest>,
    ) -> Result<Response<()>, Status> {
        let hash = bearer_hash(request.metadata())?;
        let request_id = telemetry::request_id(request.metadata());
        let input = request.into_inner();
        let effect = PermissionOverride::try_from(input.effect)
            .map_err(|_| Status::invalid_argument("권한 효과가 유효하지 않습니다."))?;
        self.apply(
            &hash,
            request_id,
            input.user_id,
            Change::Permission {
                id: input.permission_id,
                effect,
            },
            input.expires_at_unix_seconds,
        )
        .await
    }

    /// 감사 조회 권한을 확인하고 선택한 사용자와 이전 행 커서 조건에 맞는 역할·권한 변경 기록을 조회한다.
    async fn list_access_audit(
        &self,
        request: Request<ListAccessAuditRequest>,
    ) -> Result<Response<ListAccessAuditResponse>, Status> {
        let hash = bearer_hash(request.metadata())?;
        let request_id = telemetry::request_id(request.metadata());
        let input = request.into_inner();
        if input.before_id.is_some_and(|id| id <= 0) || input.user_id.is_some_and(|id| id <= 0) {
            return Err(Status::invalid_argument(
                "감사 커서와 사용자 ID는 양수여야 합니다.",
            ));
        }
        let db_error = |e| db_status(e, request_id);
        let (mut tx, _) = self
            .authorized_transaction(&hash, AUDIT_READ, request_id)
            .await?;
        let mut entries = sqlx::query(include_str!("access_admin/list_audit.sql"))
            .bind(input.before_id)
            .bind(input.user_id)
            .bind((PAGE_SIZE + 1) as i64)
            .try_map(|r: sqlx::postgres::PgRow| {
                Ok(AccessAuditEntry {
                    id: r.try_get("id")?,
                    actor_user_id: r.try_get("actor_user_id")?,
                    user_id: r.try_get("user_id")?,
                    action: r.try_get("action")?,
                    resource_type: r.try_get("resource_type")?,
                    resource_id: r.try_get("resource_id")?,
                    request_id: r.try_get("request_id")?,
                    expires_at_unix_seconds: r.try_get("expires_at")?,
                    occurred_at_unix_seconds: r.try_get("occurred_at")?,
                })
            })
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        let next_before_id = if entries.len() > PAGE_SIZE {
            entries.truncate(PAGE_SIZE);
            entries.last().map(|entry| entry.id)
        } else {
            None
        };
        Ok(Response::new(ListAccessAuditResponse {
            entries,
            next_before_id,
        }))
    }
}

#[cfg(test)]
mod tests;
