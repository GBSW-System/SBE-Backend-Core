use crate::database::Database;
use crate::security_support::{bearer_hash, require_global};
use crate::rpc::services::{
    IssueServiceAccountRequest, IssuedServiceAccount, OwnConfiguration, RegisterServiceRequest,
    RevokeServiceAccountRequest, ServiceId, ServiceInfo, SetServiceStatusRequest,
    school_services_server::SchoolServices as SchoolServicesApi,
};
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
pub(crate) const SCOPES: &[&str] = &[
    "configuration.read",
    "events.consume",
    "jobs.schedule",
    "ports.report",
    "ports.read",
    "academic.roster.read",
    "roster.delegated",
    "timetable.self",
    "meals.read",
    "dormitory.self",
    "oj.self",
    "timetable.manage",
    "meals.manage",
    "dormitory.manage",
    "oj.manage",
];

pub(crate) struct SchoolServices {
    db: Database,
}

impl SchoolServices {
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }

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

fn db_error(err: sqlx::Error) -> Status {
    telemetry::log_db_error("service.registry", None, None, &err);
    Status::internal("서비스 관리 요청을 처리할 수 없습니다.")
}

pub(crate) fn new_credential() -> Result<(String, [u8; 32]), Status> {
    let mut random = Zeroizing::new([0u8; 32]);
    SysRng
        .try_fill_bytes(&mut *random)
        .map_err(|_| Status::internal("서비스 자격 증명을 발급할 수 없습니다."))?;
    let access_token = format!("sbe_svc_{}", URL_SAFE_NO_PAD.encode(&*random));
    let hash = Sha256::digest(access_token.as_bytes());
    Ok((access_token, hash.into()))
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 100 && !name.contains('\0')
}

fn positive(id: i64) -> Result<(), Status> {
    if id <= 0 {
        return Err(Status::invalid_argument("ID는 양수여야 합니다."));
    }
    Ok(())
}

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
pub(crate) async fn require_service(
    db: &mut PgConnection,
    hash: &[u8; 32],
    scope: &str,
) -> Result<i64, Status> {
    Ok(require_service_account(db, hash, scope).await?.service_id)
}

pub(crate) struct ServiceCredential {
    pub(crate) service_id: i64,
    pub(crate) account_id: i64,
    pub(crate) credential_revision: i64,
    pub(crate) lifecycle_revision: i64,
}

pub(crate) async fn require_service_account(
    db: &mut PgConnection,
    hash: &[u8; 32],
    scope: &str,
) -> Result<ServiceCredential, Status> {
    let result: Option<(i64, i64, i64, i64, bool)> = sqlx::query_as(
        "SELECT a.service_id, a.id, a.credential_revision, s.lifecycle_revision, EXISTS(
              SELECT 1 FROM service_account_permissions g JOIN permissions p ON p.id=g.permission_id
              WHERE g.service_account_id=a.id AND p.code=$2 AND p.service_id IS NULL AND p.is_system AND p.is_active)
         FROM service_accounts a JOIN services s ON s.id=a.service_id
         WHERE a.token_hash=$1 AND a.status='ACTIVE' AND s.status='ACTIVE' FOR SHARE OF s,a",
    )
    .bind(hash.as_slice())
    .bind(format!("service-account.{scope}"))
    .fetch_optional(db)
    .await
    .map_err(db_error)?;
    match result {
        Some((service_id, account_id, credential_revision, lifecycle_revision, true)) => {
            Ok(ServiceCredential {
                service_id,
                account_id,
                credential_revision,
                lifecycle_revision,
            })
        }
        Some(_) => Err(Status::permission_denied(
            "이 서비스 계정의 권한이 부족합니다.",
        )),
        None => Err(Status::unauthenticated(
            "유효한 서비스 자격 증명이 필요합니다.",
        )),
    }
}

#[tonic::async_trait]
impl SchoolServicesApi for SchoolServices {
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

    async fn issue_service_account(
        &self,
        request: Request<IssueServiceAccountRequest>,
    ) -> Result<Response<IssuedServiceAccount>, Status> {
        let (mut tx, actor, request_id) = self.admin(request.metadata()).await?;
        let mut input = request.into_inner();
        positive(input.service_id)?;
        if !valid_name(&input.name)
            || input.scopes.is_empty()
            || input.scopes.len() > SCOPES.len()
            || input.scopes.iter().any(|s| !SCOPES.contains(&s.as_str()))
        {
            return Err(Status::invalid_argument(
                "서비스 계정 이름과 허용할 권한을 확인하세요.",
            ));
        }
        input.scopes.sort();
        input.scopes.dedup();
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
        for scope in &input.scopes {
            let rows = sqlx::query(
                "INSERT INTO service_account_permissions (service_account_id,permission_id)
                 SELECT $1,id FROM permissions
                 WHERE code=$2 AND service_id IS NULL AND is_system AND is_active",
            )
            .bind(account_id)
            .bind(format!("service-account.{scope}"))
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            if rows.rows_affected() != 1 {
                return Err(Status::failed_precondition(
                    "사용할 수 없는 서비스 권한입니다.",
                ));
            }
        }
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
