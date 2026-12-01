//! 서비스 운영용 RPC에서 관리자 권한과 서비스 계정 범위를 검사하고 변경 및 감사 기록을 같은 트랜잭션에 담는다.

mod catalog;
mod monitoring;
#[cfg(test)]
mod tests;

use crate::database::Database;
use crate::rpc::ops::{operations_server::Operations as OperationsApi, *};
use crate::school_services::{record, require_service};
use crate::security_support::{bearer_hash, require_global};
use crate::telemetry;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Row, Transaction};
use tonic::{Request, Response, Status, metadata::MetadataMap};
use uuid::Uuid;

/// 서비스 카탈로그, 계정, 점검, 작업과 감사 로그를 다루는 운영용 RPC 핸들러다.
pub(crate) struct Operations {
    db: Database,
}

/// 운영 요청의 트랜잭션, 인증된 관리자 또는 서비스 ID와 감사 추적용 요청 ID를 함께 보관한다.
struct Access<'a> {
    tx: Transaction<'a, Postgres>,
    actor: Option<i64>,
    service: Option<i64>,
    request_id: Uuid,
}
/// 사용자 세션의 전역 권한을 검사할지 서비스 계정의 호출 범위를 검사할지 지정한다.
enum Authority<'a> {
    Admin(&'a str),
    Service(&'a str),
}
const MANAGE: Authority<'static> = Authority::Admin("core.services.manage");

impl Operations {
    /// 운영 RPC에서 트랜잭션을 열 수 있도록 공용 DB 핸들을 받는다.
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }

    /// 요구 권한에 맞춰 Bearer 자격을 검사하고 인증된 주체와 열린 트랜잭션을 반환한다.
    async fn access(
        &self,
        metadata: &MetadataMap,
        authority: Authority<'_>,
    ) -> Result<Access<'_>, Status> {
        let hash = bearer_hash(metadata)?;
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        let (actor, service) = match authority {
            Authority::Admin(permission) => (
                Some(require_global(&mut tx, &hash, permission).await?),
                None,
            ),
            Authority::Service(scope) => {
                (None, Some(require_service(&mut tx, &hash, scope).await?))
            }
        };
        Ok(Access {
            tx,
            actor,
            service,
            request_id: telemetry::request_id(metadata),
        })
    }
}

impl Access<'_> {
    /// 현재 트랜잭션에서 관리자, 대상 서비스, 요청 ID와 변경 내용을 연결해 감사 행을 남긴다.
    async fn audit(&mut self, service: i64, action: &str, details: Value) -> Result<(), Status> {
        let actor = self
            .actor
            .ok_or_else(|| Status::permission_denied("관리 권한이 필요합니다."))?;
        record(
            &mut self.tx,
            actor,
            self.request_id,
            service,
            action,
            details,
        )
        .await
    }
}

/// 운영 DB 오류를 추적 로그에 남기고 호출자에게 공통 내부 오류를 반환한다.
fn db_error(err: sqlx::Error) -> Status {
    telemetry::log_db_error("operations", None, None, &err);
    Status::internal("운영 요청을 처리할 수 없습니다.")
}
/// 서비스 또는 그 하위 리소스가 조회되지 않을 때 사용할 gRPC 상태다.
fn missing() -> Status {
    Status::not_found("요청한 리소스를 찾을 수 없습니다.")
}
/// 요청자가 알고 있던 리비전과 저장된 값이 다를 때 중단 상태를 반환한다.
fn conflict() -> Status {
    Status::aborted("현재 버전과 일치하지 않습니다.")
}
/// 운영 요청의 형식이나 범위 검사가 실패했음을 나타낸다.
fn invalid() -> Status {
    Status::invalid_argument("입력값을 확인하세요.")
}
/// 필수 식별자를 양수로 제한하고 통과한 값을 그대로 반환한다.
fn positive(id: i64) -> Result<i64, Status> {
    if id > 0 { Ok(id) } else { Err(invalid()) }
}
/// 목록의 선택적 이전 ID를 검증한다. 첫 페이지에서 생략한 커서는 그대로 허용한다.
fn before(id: Option<i64>) -> Result<Option<i64>, Status> {
    id.map(positive).transpose()
}
/// 누락되거나 음수인 기대 리비전을 거부한다. 최초 변경에 쓰이는 0은 허용한다.
fn expected(id: Option<i64>) -> Result<i64, Status> {
    id.filter(|v| *v >= 0).ok_or_else(invalid)
}
/// 표시 문자열이 공백뿐인지, 글자 수가 한도를 넘는지, NUL 문자를 포함하는지 확인한다.
fn label(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.chars().count() <= max && !value.contains('\0')
}
/// 지원하는 Unix 초를 UTC 시각으로 변환하고 범위 밖 입력을 거부한다.
fn unix(value: i64) -> Result<time::OffsetDateTime, Status> {
    if !(0..=253402300799).contains(&value) {
        return Err(invalid());
    }
    time::OffsetDateTime::from_unix_timestamp(value).map_err(|_| invalid())
}
/// 최대 20행을 반환한다. 여분의 행이 있으면 마지막으로 반환한 항목의 키를 다음 커서로 제공한다.
fn page<T>(mut rows: Vec<T>, key: impl Fn(&T) -> i64) -> (Vec<T>, Option<i64>) {
    let more = rows.len() > 20;
    rows.truncate(20);
    let cursor = if more { rows.last().map(key) } else { None };
    (rows, cursor)
}
/// 서비스가 존재하는지 확인하고 공유 잠금으로 현재 트랜잭션 동안 참조한다.
async fn service(db: &mut PgConnection, id: i64) -> Result<(), Status> {
    sqlx::query("SELECT id FROM services WHERE id=$1 FOR SHARE")
        .bind(positive(id)?)
        .fetch_optional(db)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    Ok(())
}
/// 서비스 행에 쓰기 잠금을 잡고 상태와 생명주기 리비전을 읽어 후속 검증에 사용한다.
async fn lock_service(db: &mut PgConnection, id: i64) -> Result<(String, i64), Status> {
    sqlx::query_as("SELECT status::text,lifecycle_revision FROM services WHERE id=$1 FOR UPDATE")
        .bind(positive(id)?)
        .fetch_optional(db)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)
}

#[tonic::async_trait]
impl OperationsApi for Operations {
    /// 서비스 관리 권한을 검사하고 등록된 서비스 목록의 한 페이지를 반환한다.
    async fn list_services(
        &self,
        request: Request<PageRequest>,
    ) -> Result<Response<ServicePage>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::list_services(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 서비스 이름과 설명 변경을 관리자 세션으로 실행하고 커밋된 리비전을 반환한다.
    async fn update_metadata(
        &self,
        request: Request<MetadataChange>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::update_metadata(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 관리자가 지정한 필수 서비스 목록을 검증해 교체하고 새 생명주기 리비전을 반환한다.
    async fn set_dependencies(
        &self,
        request: Request<DependencyChange>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::set_dependencies(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 관리자에게 지정한 서비스 계정과 부여된 범위를 페이지 단위로 반환한다.
    async fn list_accounts(
        &self,
        request: Request<ServicePageRequest>,
    ) -> Result<Response<AccountPage>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::list_accounts(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 활성 서비스 계정의 호출 범위를 교체하고 새 자격 리비전을 반환한다.
    async fn set_account_scopes(
        &self,
        request: Request<AccountScopeChange>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::set_account_scopes(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }

    /// 관리자 요청으로 서비스 계정의 토큰을 교체하고 커밋 후 새 자격을 반환한다.
    async fn rotate_account(
        &self,
        request: Request<RotationRequest>,
    ) -> Result<Response<Credential>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::rotate_account(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 서비스 관리 권한으로 해당 서비스의 점검 일정과 상태를 페이지로 조회한다.
    async fn list_maintenance(
        &self,
        request: Request<ServicePageRequest>,
    ) -> Result<Response<MaintenancePage>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::list_maintenance(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 새 점검 기간을 등록하고 대상 일정의 ID와 리비전을 반환한다.
    async fn schedule_maintenance(
        &self,
        request: Request<MaintenanceRequest>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::schedule_maintenance(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 관리자 권한으로 기존 점검 상태를 변경하고 변경된 리비전을 반환한다.
    async fn change_maintenance(
        &self,
        request: Request<MaintenanceState>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::change_maintenance(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 서비스 상태와 필수 의존 서비스 및 점검 상태를 함께 확인할 수 있는 응답을 반환한다.
    async fn get_readiness(
        &self,
        request: Request<ServiceKey>,
    ) -> Result<Response<CatalogReadiness>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::get_readiness(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 등록된 서비스 설정 스키마와 스키마 리비전을 조회한다.
    async fn get_schema(
        &self,
        request: Request<ServiceKey>,
    ) -> Result<Response<ConfigSchema>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::get_schema(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 현재 설정과 호환되는 새 스키마를 저장하고 스키마 리비전을 반환한다.
    async fn set_schema(
        &self,
        request: Request<SchemaChange>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::set_schema(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 제안한 서비스 설정을 해당 서비스의 스키마로 검사하고 검증 결과를 반환한다.
    async fn validate_configuration(
        &self,
        request: Request<ValidationRequest>,
    ) -> Result<Response<Validation>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::validate_configuration(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 관리자가 지정한 서비스 또는 configuration.read 범위를 지닌 서비스 계정 자신의 플래그 목록을 반환한다.
    async fn list_flags(
        &self,
        request: Request<ServicePageRequest>,
    ) -> Result<Response<FlagPage>, Status> {
        let mut a = self
            .access(
                request.metadata(),
                if request.get_ref().service_id == 0 {
                    Authority::Service("configuration.read")
                } else {
                    MANAGE
                },
            )
            .await?;
        let result = catalog::list_flags(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 관리자 요청으로 기능 플래그를 생성하거나 기대 리비전에 맞춰 갱신한다.
    async fn set_flag(&self, request: Request<FlagChange>) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::set_flag(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 서비스 관리자가 구독을 구성할 때 쓸 수 있는 이벤트 유형과 버전을 반환한다.
    async fn event_types(
        &self,
        request: Request<()>,
    ) -> Result<Response<EventTypesResponse>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = monitoring::event_types(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 관리자에게 지정한 서비스가 등록한 이벤트 구독 목록을 반환한다.
    async fn subscriptions(
        &self,
        request: Request<ServiceKey>,
    ) -> Result<Response<SubscriptionsResponse>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = monitoring::subscriptions(&mut a, request.into_inner().service_id).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 토큰에서 확인한 서비스 ID를 기준으로 events.consume 계정 자신의 구독 목록을 반환한다.
    async fn own_subscriptions(
        &self,
        request: Request<()>,
    ) -> Result<Response<SubscriptionsResponse>, Status> {
        let mut a = self
            .access(request.metadata(), Authority::Service("events.consume"))
            .await?;
        let service_id = a
            .service
            .ok_or_else(|| Status::unauthenticated("서비스 계정이 필요합니다."))?;
        let result = monitoring::subscriptions(&mut a, service_id).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 서비스 관리자는 지정한 서비스의 작업을, 소비 계정은 자신의 작업을 페이지로 조회한다.
    async fn list_jobs(&self, request: Request<JobQuery>) -> Result<Response<JobPage>, Status> {
        let mut a = self
            .access(
                request.metadata(),
                if request.get_ref().service_id.is_some() {
                    MANAGE
                } else {
                    Authority::Service("events.consume")
                },
            )
            .await?;
        let result = monitoring::list_jobs(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 대상 작업이 호출자의 조회 범위에 있는지 확인하고 작업을 실행했던 시도 기록을 반환한다.
    async fn list_attempts(
        &self,
        request: Request<AttemptQuery>,
    ) -> Result<Response<AttemptPage>, Status> {
        let mut a = self
            .access(
                request.metadata(),
                if request.get_ref().service_id.is_some() {
                    MANAGE
                } else {
                    Authority::Service("events.consume")
                },
            )
            .await?;
        let result = monitoring::list_attempts(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 관리자가 최종 실패 작업을 다시 대기열에 넣도록 요청하고 재처리 기준 번호를 반환한다.
    async fn redrive_job(
        &self,
        request: Request<RedriveRequest>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = monitoring::redrive_job(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 개인정보 접근 감사와 일반 감사에 각각 필요한 권한을 검사한 뒤 검색 결과를 반환한다.
    async fn search_audit(
        &self,
        request: Request<AuditQuery>,
    ) -> Result<Response<AuditPage>, Status> {
        let mut a = self
            .access(
                request.metadata(),
                Authority::Admin(if request.get_ref().privacy {
                    "core.privacy.audit.read"
                } else {
                    "core.audit.read"
                }),
            )
            .await?;
        let result = monitoring::search_audit(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 운영 조회 권한을 확인하고 DB 연결 풀과 영속 작업 대기열의 지표를 반환한다.
    async fn get_metrics(&self, request: Request<()>) -> Result<Response<Metrics>, Status> {
        let mut a = self
            .access(request.metadata(), Authority::Admin("core.ops.read"))
            .await?;
        let result = monitoring::metrics(&mut a, self.db.pool()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 운영 권한 검사에 쓰인 DB 트랜잭션까지 정상 커밋한 경우 database_ready가 참인 응답을 반환한다.
    async fn core_readiness(&self, request: Request<()>) -> Result<Response<CoreHealth>, Status> {
        let a = self
            .access(request.metadata(), Authority::Admin("core.ops.read"))
            .await?;
        let result = CoreHealth {
            database_ready: true,
        };
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
}
