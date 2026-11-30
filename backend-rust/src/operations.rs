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

pub(crate) struct Operations {
    db: Database,
}

struct Access<'a> {
    tx: Transaction<'a, Postgres>,
    actor: Option<i64>,
    service: Option<i64>,
    request_id: Uuid,
}
enum Authority<'a> {
    Admin(&'a str),
    Service(&'a str),
}
const MANAGE: Authority<'static> = Authority::Admin("core.services.manage");

impl Operations {
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }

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

fn db_error(err: sqlx::Error) -> Status {
    telemetry::log_db_error("operations", None, None, &err);
    Status::internal("운영 요청을 처리할 수 없습니다.")
}
fn missing() -> Status {
    Status::not_found("요청한 리소스를 찾을 수 없습니다.")
}
fn conflict() -> Status {
    Status::aborted("현재 버전과 일치하지 않습니다.")
}
fn invalid() -> Status {
    Status::invalid_argument("입력값을 확인하세요.")
}
fn positive(id: i64) -> Result<i64, Status> {
    if id > 0 { Ok(id) } else { Err(invalid()) }
}
fn before(id: Option<i64>) -> Result<Option<i64>, Status> {
    id.map(positive).transpose()
}
fn expected(id: Option<i64>) -> Result<i64, Status> {
    id.filter(|v| *v >= 0).ok_or_else(invalid)
}
fn label(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.chars().count() <= max && !value.contains('\0')
}
fn unix(value: i64) -> Result<chrono::DateTime<chrono::Utc>, Status> {
    if !(0..=253402300799).contains(&value) {
        return Err(invalid());
    }
    chrono::DateTime::from_timestamp(value, 0).ok_or_else(invalid)
}
fn page<T>(mut rows: Vec<T>, key: impl Fn(&T) -> i64) -> (Vec<T>, Option<i64>) {
    let more = rows.len() > 20;
    rows.truncate(20);
    let cursor = if more { rows.last().map(key) } else { None };
    (rows, cursor)
}
async fn service(db: &mut PgConnection, id: i64) -> Result<(), Status> {
    sqlx::query("SELECT id FROM services WHERE id=$1 FOR SHARE")
        .bind(positive(id)?)
        .fetch_optional(db)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    Ok(())
}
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
    async fn list_services(
        &self,
        request: Request<PageRequest>,
    ) -> Result<Response<ServicePage>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::list_services(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    async fn update_metadata(
        &self,
        request: Request<MetadataChange>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::update_metadata(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    async fn set_dependencies(
        &self,
        request: Request<DependencyChange>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::set_dependencies(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    async fn list_accounts(
        &self,
        request: Request<ServicePageRequest>,
    ) -> Result<Response<AccountPage>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::list_accounts(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    async fn set_account_scopes(
        &self,
        request: Request<AccountScopeChange>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::set_account_scopes(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }

    async fn rotate_account(
        &self,
        request: Request<RotationRequest>,
    ) -> Result<Response<Credential>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::rotate_account(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    async fn list_maintenance(
        &self,
        request: Request<ServicePageRequest>,
    ) -> Result<Response<MaintenancePage>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::list_maintenance(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    async fn schedule_maintenance(
        &self,
        request: Request<MaintenanceRequest>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::schedule_maintenance(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    async fn change_maintenance(
        &self,
        request: Request<MaintenanceState>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::change_maintenance(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    async fn get_readiness(
        &self,
        request: Request<ServiceKey>,
    ) -> Result<Response<CatalogReadiness>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::get_readiness(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    async fn get_schema(
        &self,
        request: Request<ServiceKey>,
    ) -> Result<Response<ConfigSchema>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::get_schema(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    async fn set_schema(
        &self,
        request: Request<SchemaChange>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::set_schema(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    async fn validate_configuration(
        &self,
        request: Request<ValidationRequest>,
    ) -> Result<Response<Validation>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::validate_configuration(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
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
    async fn set_flag(&self, request: Request<FlagChange>) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = catalog::set_flag(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    async fn event_types(
        &self,
        request: Request<()>,
    ) -> Result<Response<EventTypesResponse>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = monitoring::event_types(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    async fn subscriptions(
        &self,
        request: Request<ServiceKey>,
    ) -> Result<Response<SubscriptionsResponse>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = monitoring::subscriptions(&mut a, request.into_inner().service_id).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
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
    async fn redrive_job(
        &self,
        request: Request<RedriveRequest>,
    ) -> Result<Response<Revision>, Status> {
        let mut a = self.access(request.metadata(), MANAGE).await?;
        let result = monitoring::redrive_job(&mut a, request.into_inner()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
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
    async fn get_metrics(&self, request: Request<()>) -> Result<Response<Metrics>, Status> {
        let mut a = self
            .access(request.metadata(), Authority::Admin("core.ops.read"))
            .await?;
        let result = monitoring::metrics(&mut a, self.db.pool()).await?;
        a.tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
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
