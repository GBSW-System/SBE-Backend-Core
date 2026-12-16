//! 교내 서비스의 등록과 활성 상태, 필수 의존 관계, 서브 백엔드의 서비스 계정 발급·회수를 관리한다.

use crate::database::Database;
use crate::rpc::services::{
    IssueServiceAccountRequest, IssuedServiceAccount, OwnConfiguration, RegisterServiceRequest,
    RevokeServiceAccountRequest, ServiceId, ServiceInfo, SetServiceStatusRequest,
    school_services_server::SchoolServices as SchoolServicesApi,
};
use crate::security_support::{bearer_hash, require_global};
use crate::telemetry;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{TryRng, rngs::SysRng};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Postgres, Transaction};
use tonic::{Request, Response, Status, metadata::MetadataMap};
use uuid::Uuid;
use zeroize::Zeroizing;

const MANAGE: &str = "core.services.manage";
pub(crate) const CHAT_SEND_SCOPE: &str = "chat.send";
const SERVICE_SCOPE_PREFIX: &str = "service-account.";
const MAX_SERVICE_SCOPES: usize = 128;
const MAX_SERVICE_SCOPE_BYTES: usize = 128 - SERVICE_SCOPE_PREFIX.len();

/// 권한 이름에 사용할 수 있는 형식과 길이를 확인한다.
pub(crate) fn valid_service_scope(scope: &str) -> bool {
    scope.len() <= MAX_SERVICE_SCOPE_BYTES
        && scope.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && scope.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte)
        })
}

/// 발급과 범위 변경에 공통으로 사용할 요청 크기와 권한 이름을 검증하고 중복을 제거한다.
pub(crate) fn normalize_service_scopes(scopes: &mut Vec<String>) -> Result<(), Status> {
    if scopes.len() > MAX_SERVICE_SCOPES || scopes.iter().any(|scope| !valid_service_scope(scope)) {
        return Err(Status::invalid_argument(
            "서비스 계정의 허용 권한을 확인하세요.",
        ));
    }
    scopes.sort_unstable();
    scopes.dedup();
    Ok(())
}

/// 코어 권한 카탈로그에 등록된 서비스 범위를 조회하고 트랜잭션이 끝날 때까지 상태를 잠근다.
pub(crate) async fn service_scope_ids(
    db: &mut PgConnection,
    scopes: &[String],
) -> Result<Vec<i64>, Status> {
    let codes: Vec<_> = scopes
        .iter()
        .map(|scope| format!("{SERVICE_SCOPE_PREFIX}{scope}"))
        .collect();
    let rows: Vec<(i64, bool)> = sqlx::query_as(
        "SELECT id,is_active FROM permissions
         WHERE code COLLATE \"C\"=ANY($1) AND service_id IS NULL AND is_system ORDER BY id FOR SHARE",
    )
    .bind(&codes)
    .fetch_all(db)
    .await
    .map_err(db_error)?;
    if rows.len() != codes.len() {
        return Err(Status::invalid_argument("등록된 서비스 권한이 아닙니다."));
    }
    if rows.iter().any(|(_, active)| !active) {
        return Err(Status::failed_precondition(
            "사용할 수 없는 서비스 권한입니다.",
        ));
    }
    Ok(rows.into_iter().map(|(id, _)| id).collect())
}

/// 서비스 관리 gRPC 요청과 서비스 계정의 자체 설정 조회에 사용하는 DB 핸들러다.
pub(crate) struct SchoolServices {
    db: Database,
}

impl SchoolServices {
    /// 코어 DB를 공유하는 서비스 관리 핸들러를 만든다.
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }

    /// 관리자의 세션과 `core.services.manage` 권한을 확인한 뒤 트랜잭션, 작업자 ID와 요청 ID를 반환한다.
    async fn admin(
        &self,
        metadata: &MetadataMap,
    ) -> Result<(Transaction<'_, Postgres>, i64, Uuid), Status> {
        let digest = bearer_hash(metadata)?;
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        let actor = require_global(&mut tx, &digest, MANAGE).await?;
        Ok((tx, actor, telemetry::request_id(metadata)))
    }
}

/// DB 오류는 서버에 기록하고 서비스 관리 호출자에게 공통 gRPC 오류를 보낸다.
pub(crate) fn db_error(err: sqlx::Error) -> Status {
    telemetry::log_db_error("service.registry", None, None, &err);
    Status::internal("서비스 관리 요청을 처리할 수 없습니다.")
}

/// 임의의 32바이트로 서비스 토큰 원문과 SHA-256 해시를 만든다. 발급 응답에는 원문을, 저장소에는 해시를 사용한다.
pub(crate) fn new_credential() -> Result<(String, [u8; 32]), Status> {
    let mut random = Zeroizing::new([0u8; 32]);
    SysRng
        .try_fill_bytes(&mut *random)
        .map_err(|_| Status::internal("서비스 자격 증명을 발급할 수 없습니다."))?;
    let access_token = format!("sbe_svc_{}", URL_SAFE_NO_PAD.encode(random.as_slice()));
    let hash = Sha256::digest(access_token.as_bytes());
    Ok((access_token, hash.into()))
}

/// 이름이 공백으로만 되어 있거나 NUL 문자를 포함하거나 100자를 넘으면 거절한다.
fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 100 && !name.contains('\0')
}

/// 요청 대상의 ID가 양수인지 검사한다.
fn positive(id: i64) -> Result<(), Status> {
    if id <= 0 {
        return Err(Status::invalid_argument("ID는 양수여야 합니다."));
    }
    Ok(())
}

/// 서비스 상태와 생명주기 버전, ID 순으로 정렬된 필수 의존 서비스 목록을 조회한다.
async fn info(db: &mut PgConnection, id: i64) -> Result<ServiceInfo, Status> {
    let (code, name, status, revision, required_service_ids) = sqlx::query_as(
        "SELECT code::text,name::text,status::text,lifecycle_revision,
             ARRAY(SELECT dependency_id FROM service_dependencies WHERE service_id=s.id AND is_required ORDER BY dependency_id)
         FROM services s WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(db_error)?
    .ok_or_else(|| Status::not_found("서비스가 없습니다."))?;
    Ok(ServiceInfo {
        id,
        code,
        name,
        status,
        revision,
        required_service_ids,
    })
}

// 작업자·대상·요청 ID를 저장한다. 계정의 원본 자격 증명이나 해시는 감사 데이터에 넣지 않는다.
/// 관리 작업의 요청 ID와 서비스, 작업자 및 세부 정보를 감사 로그에 저장한다.
pub(crate) async fn record(
    db: &mut PgConnection,
    actor: i64,
    request_id: Uuid,
    id: i64,
    action: &str,
    details: Value,
) -> Result<(), Status> {
    sqlx::query(
        "INSERT INTO audit_logs (request_id, actor_type, actor_user_id, event_type, action,
                                 service_id, resource_type, resource_id, result, data)
         VALUES ($1, 'USER', $2, 'ADMINISTRATIVE', $3, $4, 'service', $5, 'SUCCESS', $6)",
    )
    .bind(request_id.to_string())
    .bind(actor)
    .bind(action)
    .bind(id)
    .bind(id.to_string())
    .bind(details)
    .execute(db)
    .await
    .map_err(db_error)?;
    Ok(())
}

// 서비스 자격 증명으로 인증한다. 소유 서비스와 함께 잠가 비활성화·계정 회수와 직렬화한다.
/// 토큰과 요청 범위를 검증하고 자원 조회 범위를 제한할 소유 서비스 ID를 반환한다.
pub(crate) async fn require_service(
    db: &mut PgConnection,
    hash: &[u8; 32],
    scope: &str,
) -> Result<i64, Status> {
    Ok(require_service_account(db, hash, scope).await?.service_id)
}

/// 서비스 계정 인증 당시의 소유 서비스와 계정 ID, 자격 증명 및 서비스 상태의 버전을 담는다.
pub(crate) struct ServiceCredential {
    pub(crate) service_id: i64,
    pub(crate) account_id: i64,
    /// 토큰 교체·회수를 구별하는 계정 버전이다.
    pub(crate) credential_revision: i64,
    /// 서비스 활성 상태가 변경되었는지 판별할 때 사용할 버전이다.
    pub(crate) lifecycle_revision: i64,
}

/// 활성 서비스·계정에 공유 잠금을 걸고 요청 범위에 해당하는 시스템 권한이 현재 부여됐는지 확인한다.
pub(crate) async fn require_service_account(
    db: &mut PgConnection,
    hash: &[u8; 32],
    scope: &str,
) -> Result<ServiceCredential, Status> {
    let (service_id, account_id, credential_revision, lifecycle_revision) =
        sqlx::query_as::<_, (i64, i64, i64, i64)>(
            "SELECT a.service_id, a.id, a.credential_revision, s.lifecycle_revision
             FROM service_accounts a JOIN services s ON s.id=a.service_id
             WHERE a.token_hash=$1 AND a.status='ACTIVE' AND s.status='ACTIVE' FOR SHARE OF s,a",
        )
        .bind(hash.as_slice())
        .fetch_optional(&mut *db)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Status::unauthenticated("유효한 서비스 자격 증명이 필요합니다."))?;
    // 잠금을 기다린 동안 커밋된 범위 변경은 다음 SQL 문의 새 스냅샷에서 확인한다.
    let allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM service_account_permissions g JOIN permissions p ON p.id=g.permission_id
         WHERE g.service_account_id=$1 AND p.code=$2 AND p.service_id IS NULL AND p.is_system AND p.is_active)",
    ).bind(account_id).bind(format!("{SERVICE_SCOPE_PREFIX}{scope}")).fetch_one(db).await.map_err(db_error)?;
    if !allowed {
        return Err(Status::permission_denied(
            "이 서비스 계정의 권한이 부족합니다.",
        ));
    }
    Ok(ServiceCredential {
        service_id,
        account_id,
        credential_revision,
        lifecycle_revision,
    })
}

#[tonic::async_trait]
impl SchoolServicesApi for SchoolServices {
    /// 서비스 코드와 필수 의존 대상을 검증하고 비활성 서비스 및 의존 관계를 감사 기록과 함께 저장한다.
    async fn register_service(
        &self,
        request: Request<RegisterServiceRequest>,
    ) -> Result<Response<ServiceInfo>, Status> {
        let (mut tx, actor, request_id) = self.admin(request.metadata()).await?;
        let mut input = request.into_inner();
        if input.code.is_empty()
            || input.code.len() > 64
            || !input.code.as_bytes()[0].is_ascii_lowercase()
            || !input
                .code
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_')
            || !valid_name(&input.name)
            || input.required_service_ids.len() > 64
            || input.required_service_ids.iter().any(|&id| id <= 0)
        {
            return Err(Status::invalid_argument(
                "서비스 코드, 이름 또는 필수 의존 서비스 ID가 올바르지 않습니다.",
            ));
        }
        input.required_service_ids.sort_unstable();
        input.required_service_ids.dedup();
        if !input.required_service_ids.is_empty() {
            let rows: Vec<i64> = sqlx::query_scalar(
                "SELECT id FROM services WHERE id=ANY($1) ORDER BY id FOR KEY SHARE",
            )
            .bind(&input.required_service_ids)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
            if rows != input.required_service_ids {
                return Err(Status::not_found("의존 서비스를 찾을 수 없습니다."));
            }
        }
        // 등록 시 이미 존재하는 서비스만 참조하므로 신규 서비스 사이에 순환 의존이 생기지 않는다.
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO services (code,name,lifecycle_revision) VALUES ($1,$2,1)
                ON CONFLICT (code) DO NOTHING RETURNING id",
        )
        .bind(&input.code)
        .bind(&input.name)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Status::already_exists("이미 등록된 서비스 코드입니다."))?;
        sqlx::query(
            "INSERT INTO service_dependencies (service_id, dependency_id)
             SELECT $1, unnest($2::bigint[])",
        )
        .bind(id)
        .bind(&input.required_service_ids)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        let result = info(&mut tx, id).await?;
        let details = json!({
            "revision": result.revision,
            "code": result.code,
            "name": result.name,
            "status": result.status,
            "requiredServiceIds": result.required_service_ids
        });
        record(
            &mut tx,
            actor,
            request_id,
            id,
            "service.registered",
            details,
        )
        .await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }

    /// 서비스 관리 권한을 확인해 지정한 서비스의 등록 정보와 필수 의존 서비스를 반환한다.
    async fn get_service(
        &self,
        request: Request<ServiceId>,
    ) -> Result<Response<ServiceInfo>, Status> {
        let (mut tx, _, _) = self.admin(request.metadata()).await?;
        let id = request.into_inner().id;
        positive(id)?;
        let service = info(&mut tx, id).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(service))
    }

    /// 예상 버전을 확인하고 필수 의존 관계를 유지할 수 있을 때 활성 상태를 변경한다.
    /// 활성화에는 필수 의존 서비스가 먼저 활성 상태여야 하며, 비활성화에는 이 서비스를 필요로 하는 활성 서비스가 없어야 한다.
    async fn set_service_status(
        &self,
        request: Request<SetServiceStatusRequest>,
    ) -> Result<Response<ServiceInfo>, Status> {
        let (mut tx, actor, request_id) = self.admin(request.metadata()).await?;
        let input = request.into_inner();
        positive(input.id)?;
        let expected = input
            .expected_revision
            .filter(|v| *v >= 0)
            .ok_or_else(|| Status::invalid_argument("expectedRevision이 필요합니다."))?;
        let active = input
            .active
            .ok_or_else(|| Status::invalid_argument("active가 필요합니다."))?;
        // 드물게 수행되는 생명주기 전환을 직렬화한다. 한쪽의 활성화와 다른 쪽의 중지가 교차할 수 없다.
        sqlx::query("SELECT pg_advisory_xact_lock(1935828325,1)")
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        let (current, revision): (String, i64) = sqlx::query_as(
            "SELECT status::text,lifecycle_revision FROM services WHERE id=$1 FOR UPDATE",
        )
        .bind(input.id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Status::not_found("서비스가 없습니다."))?;
        if revision != expected {
            return Err(Status::aborted("서비스 버전이 변경됐습니다."));
        }
        let target = if active { "ACTIVE" } else { "INACTIVE" };
        if current != target {
            if current != "INACTIVE" && current != "ACTIVE" {
                return Err(Status::failed_precondition(
                    "점검 또는 폐기 상태의 서비스입니다.",
                ));
            }
            let violation = if active {
                "SELECT EXISTS(SELECT 1 FROM service_dependencies d JOIN services s ON s.id=d.dependency_id
                    WHERE d.service_id=$1 AND d.is_required AND s.status<>'ACTIVE')"
            } else {
                "SELECT EXISTS(SELECT 1 FROM service_dependencies d JOIN services s ON s.id=d.service_id
                    WHERE d.dependency_id=$1 AND d.is_required AND s.status='ACTIVE')"
            };
            if sqlx::query_scalar::<_, bool>(violation)
                .bind(input.id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?
            {
                return Err(Status::failed_precondition(
                    "필수 서비스 의존 관계로 인해 상태를 변경할 수 없습니다.",
                ));
            }
            sqlx::query(
                "UPDATE services SET status=$2::services_status_type,
                                     lifecycle_revision=lifecycle_revision+1 WHERE id=$1",
            )
            .bind(input.id)
            .bind(target)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            record(
                &mut tx,
                actor,
                request_id,
                input.id,
                "service.status_changed",
                json!({"revision":revision+1,"previous":current,"status":target}),
            )
            .await?;
        }
        let result = info(&mut tx, input.id).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }

    /// 활성 서비스에 허용된 범위의 계정을 만들고 권한과 토큰 해시를 저장한 뒤 토큰 원문을 반환한다.
    async fn issue_service_account(
        &self,
        request: Request<IssueServiceAccountRequest>,
    ) -> Result<Response<IssuedServiceAccount>, Status> {
        let (mut tx, actor, request_id) = self.admin(request.metadata()).await?;
        let mut input = request.into_inner();
        positive(input.service_id)?;
        if !valid_name(&input.name) || input.scopes.is_empty() {
            return Err(Status::invalid_argument(
                "서비스 계정 이름과 허용할 권한을 확인하세요.",
            ));
        }
        normalize_service_scopes(&mut input.scopes)?;
        let ids = service_scope_ids(&mut tx, &input.scopes).await?;
        let active: bool =
            sqlx::query_scalar("SELECT status='ACTIVE' FROM services WHERE id=$1 FOR SHARE")
                .bind(input.service_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?
                .ok_or_else(|| Status::not_found("서비스가 없습니다."))?;
        if !active {
            return Err(Status::failed_precondition(
                "활성 서비스에만 계정을 발급할 수 있습니다.",
            ));
        }
        let (access_token, hash) = new_credential()?;
        let account_id = sqlx::query_scalar(
            "INSERT INTO service_accounts(service_id,client_id,name,status,token_hash)
            VALUES ($1,$2,$3,'ACTIVE',$4) RETURNING id",
        )
        .bind(input.service_id)
        .bind(Uuid::new_v4().to_string())
        .bind(input.name)
        .bind(&hash[..])
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        sqlx::query(
            "INSERT INTO service_account_permissions (service_account_id,permission_id)
             SELECT $1,unnest($2::bigint[])",
        )
        .bind(account_id)
        .bind(&ids)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        record(
            &mut tx,
            actor,
            request_id,
            input.service_id,
            "service.account_issued",
            json!({"accountId":account_id,"scopes":input.scopes}),
        )
        .await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(IssuedServiceAccount {
            account_id,
            access_token,
        }))
    }

    /// 소유 서비스와 계정을 확인해 자격 증명을 폐기하고 이후 요청에서 기존 토큰을 사용할 수 없게 한다.
    async fn revoke_service_account(
        &self,
        request: Request<RevokeServiceAccountRequest>,
    ) -> Result<Response<()>, Status> {
        let (mut tx, actor, request_id) = self.admin(request.metadata()).await?;
        let input = request.into_inner();
        positive(input.service_id)?;
        positive(input.account_id)?;
        let status: String = sqlx::query_scalar(
            "SELECT status::text FROM service_accounts WHERE id=$1 AND service_id=$2 FOR UPDATE",
        )
        .bind(input.account_id)
        .bind(input.service_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Status::not_found("해당 서비스 계정이 없습니다."))?;
        if status != "REVOKED" {
            sqlx::query("UPDATE service_accounts SET status='REVOKED',token_hash=NULL,credential_revision=credential_revision+1 WHERE id=$1")
                .bind(input.account_id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            record(
                &mut tx,
                actor,
                request_id,
                input.service_id,
                "service.account_revoked",
                json!({"accountId":input.account_id}),
            )
            .await?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(()))
    }

    /// `configuration.read` 범위의 서비스 토큰으로 인증해 토큰 소유 서비스의 설정과 버전을 반환한다.
    async fn get_own_configuration(
        &self,
        request: Request<()>,
    ) -> Result<Response<OwnConfiguration>, Status> {
        let hash = bearer_hash(request.metadata())?;
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        let service_id = require_service(&mut tx, &hash, "configuration.read").await?;
        let (configuration_revision, configuration_json) = sqlx::query_as(
            "SELECT configuration_revision,configuration::text FROM services WHERE id=$1",
        )
        .bind(service_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(OwnConfiguration {
            service_id,
            configuration_revision,
            configuration_json,
        }))
    }
}

#[cfg(test)]
mod tests;
