//! 학교 일정과 신청 양식·승인 상태를 권한 확인과 같은 트랜잭션에서 관리한다.

use crate::{
    database::Database,
    rpc::workflows::{workflows_server::Workflows as WorkflowApi, *},
    school_services::{ServiceCredential, require_service_account},
    security_support::{bearer_hash, global_actor, require_global},
    telemetry,
};
use sqlx::{PgConnection, Postgres, Transaction};
use time::OffsetDateTime;
use tonic::{Request, Response, Status, metadata::MetadataMap};
use uuid::Uuid;

mod applications;
mod calendar;
#[cfg(test)]
mod tests;

const CALENDAR_MANAGE: &str = "core.calendar.manage";
const CALENDAR_WRITE: &str = "calendar.write";
const APPLICATION_MANAGE: &str = "core.applications.manage";
const APPLICATION_REVIEW: &str = "core.applications.review";
const PAGE_SIZE: usize = 20;
const MAX_PERIOD: i64 = 366 * 24 * 60 * 60;

pub(crate) struct Workflows {
    db: Database,
}

type Tx = Transaction<'static, Postgres>;
type Reply<T> = Result<Response<T>, Status>;

impl Workflows {
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }

    async fn user(
        &self,
        metadata: &MetadataMap,
        permission: Option<&str>,
    ) -> Result<(Tx, i64), Status> {
        let hash = bearer_hash(metadata)?;
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        let actor = match permission {
            Some(permission) => require_global(&mut tx, &hash, permission).await?,
            None => global_actor(&mut tx, &hash, "").await?.0,
        };
        Ok((tx, actor))
    }

    async fn service(&self, metadata: &MetadataMap) -> Result<(Tx, ServiceCredential), Status> {
        let hash = bearer_hash(metadata)?;
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        let actor = require_service_account(&mut tx, &hash, CALENDAR_WRITE).await?;
        Ok((tx, actor))
    }
}

fn db_error(error: sqlx::Error) -> Status {
    match error.as_database_error().and_then(|e| e.code()).as_deref() {
        Some("23503") => missing(),
        Some("23505" | "40001" | "40P01") => conflict(),
        _ => {
            telemetry::log_db_error("workflows", None, None, &error);
            Status::internal("일정 또는 신청 요청을 처리할 수 없습니다.")
        }
    }
}

fn invalid() -> Status {
    Status::invalid_argument("입력값을 확인하세요.")
}
fn missing() -> Status {
    Status::not_found("요청한 리소스를 찾을 수 없습니다.")
}
fn conflict() -> Status {
    Status::aborted("현재 버전 또는 상태와 일치하지 않습니다.")
}

fn positive(value: i64) -> Result<i64, Status> {
    if value > 0 { Ok(value) } else { Err(invalid()) }
}

fn before(value: Option<i64>) -> Result<Option<i64>, Status> {
    value.map(positive).transpose()
}

fn revision(value: Option<i64>) -> Result<i64, Status> {
    value.ok_or_else(invalid).and_then(positive)
}

fn text(value: &str, max: usize, required: bool) -> Result<&str, Status> {
    let value = value.trim();
    if (required && value.is_empty())
        || value.chars().count() > max
        || value
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        return Err(invalid());
    }
    Ok(value)
}

fn period(start: i64, end: i64) -> Result<(OffsetDateTime, OffsetDateTime), Status> {
    if start < 0 || end <= start || end - start > MAX_PERIOD || end > 253402300799 {
        return Err(invalid());
    }
    Ok((
        OffsetDateTime::from_unix_timestamp(start).map_err(|_| invalid())?,
        OffsetDateTime::from_unix_timestamp(end).map_err(|_| invalid())?,
    ))
}

fn page<T>(mut rows: Vec<T>, key: impl Fn(&T) -> i64) -> (Vec<T>, Option<i64>) {
    let more = rows.len() > PAGE_SIZE;
    rows.truncate(PAGE_SIZE);
    let cursor = rows.last().filter(|_| more).map(key);
    (rows, cursor)
}

async fn commit<T>(tx: Tx, body: T) -> Reply<T> {
    tx.commit().await.map_err(db_error)?;
    Ok(Response::new(body))
}

/// 대상의 현재 학년과 배정을 서울 날짜 기준으로 조회한다.
async fn class_for_user(db: &mut PgConnection, user: i64) -> Result<Option<i64>, Status> {
    let row: Option<(Option<i64>,)> = sqlx::query_as(
        "WITH today AS (SELECT (statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date AS date)
         SELECT p.class_id FROM enrollments e JOIN academic_years y ON y.year=e.academic_year CROSS JOIN today
         CROSS JOIN LATERAL (SELECT class_id,status FROM academic_effective_placements h
           WHERE h.enrollment_id=e.id AND h.known_since<=today.date ORDER BY known_since DESC,slot DESC LIMIT 1) p
         WHERE e.student_id=$1 AND today.date BETWEEN y.start_date AND y.end_date AND p.status='ENROLLED'
         ORDER BY y.start_date DESC,e.id LIMIT 1",
    ).bind(user).fetch_optional(db).await.map_err(db_error)?;
    Ok(row.and_then(|r| r.0))
}

async fn audit(
    db: &mut PgConnection,
    request: Uuid,
    actor: Option<i64>,
    service: Option<&ServiceCredential>,
    action: &str,
    resource: &str,
    id: i64,
) -> Result<(), Status> {
    sqlx::query(
        "INSERT INTO audit_logs(request_id,actor_type,actor_user_id,actor_service_account_id,service_id,
                                event_type,action,resource_type,resource_id,result)
         VALUES ($1, $2::audit_logs_actor_type, $3, $4, $5, 'CHANGE', $6, $7, $8, 'SUCCESS')",
    ).bind(request.to_string())
     .bind(if service.is_some() { "SERVICE" } else { "USER" })
     .bind(actor).bind(service.map(|s| s.account_id)).bind(service.map(|s| s.service_id))
     .bind(action).bind(resource).bind(id.to_string()).execute(db).await.map_err(db_error)?;
    Ok(())
}

#[tonic::async_trait]
impl WorkflowApi for Workflows {
    async fn list_calendar(&self, req: Request<CalendarQuery>) -> Reply<CalendarPage> {
        let (mut tx, user) = self.user(req.metadata(), None).await?;
        let result = calendar::list(&mut tx, user, req.into_inner()).await?;
        commit(tx, result).await
    }

    async fn list_managed_calendar(&self, req: Request<CalendarQuery>) -> Reply<CalendarPage> {
        let (mut tx, _) = self.user(req.metadata(), Some(CALENDAR_MANAGE)).await?;
        let result = calendar::list_managed(&mut tx, None, req.into_inner()).await?;
        commit(tx, result).await
    }

    async fn list_service_calendar(&self, req: Request<CalendarQuery>) -> Reply<CalendarPage> {
        let (mut tx, service) = self.service(req.metadata()).await?;
        let result =
            calendar::list_managed(&mut tx, Some(service.service_id), req.into_inner()).await?;
        commit(tx, result).await
    }

    async fn save_calendar(&self, req: Request<CalendarSave>) -> Reply<CalendarEvent> {
        let (mut tx, user) = self.user(req.metadata(), Some(CALENDAR_MANAGE)).await?;
        let request = telemetry::request_id(req.metadata());
        let event = calendar::save(&mut tx, None, req.into_inner()).await?.event;
        audit(
            &mut tx,
            request,
            Some(user),
            None,
            "calendar.saved",
            "calendar_event",
            event.id,
        )
        .await?;
        commit(tx, event).await
    }

    async fn save_service_calendar(&self, req: Request<CalendarSave>) -> Reply<CalendarEvent> {
        let (mut tx, service) = self.service(req.metadata()).await?;
        let request = telemetry::request_id(req.metadata());
        let saved = calendar::save(&mut tx, Some(service.service_id), req.into_inner()).await?;
        if !saved.replayed {
            audit(
                &mut tx,
                request,
                None,
                Some(&service),
                "calendar.saved",
                "calendar_event",
                saved.event.id,
            )
            .await?;
        }
        commit(tx, saved.event).await
    }

    async fn list_calendar_history(
        &self,
        req: Request<WorkflowHistoryQuery>,
    ) -> Reply<CalendarPage> {
        let (mut tx, _) = self.user(req.metadata(), Some(CALENDAR_MANAGE)).await?;
        let result = calendar::history(&mut tx, None, req.into_inner()).await?;
        commit(tx, result).await
    }

    async fn list_service_calendar_history(
        &self,
        req: Request<WorkflowHistoryQuery>,
    ) -> Reply<CalendarPage> {
        let (mut tx, service) = self.service(req.metadata()).await?;
        let result = calendar::history(&mut tx, Some(service.service_id), req.into_inner()).await?;
        commit(tx, result).await
    }

    async fn list_workflows(&self, req: Request<WorkflowPageQuery>) -> Reply<WorkflowPage> {
        let (mut tx, user) = self.user(req.metadata(), None).await?;
        let result = applications::list_workflows(&mut tx, user, false, req.into_inner()).await?;
        commit(tx, result).await
    }

    async fn list_managed_workflows(&self, req: Request<WorkflowPageQuery>) -> Reply<WorkflowPage> {
        let (mut tx, user) = self.user(req.metadata(), Some(APPLICATION_MANAGE)).await?;
        let result = applications::list_workflows(&mut tx, user, true, req.into_inner()).await?;
        commit(tx, result).await
    }

    async fn list_assigned_workflows(
        &self,
        req: Request<WorkflowPageQuery>,
    ) -> Reply<WorkflowPage> {
        let (mut tx, user) = self.user(req.metadata(), Some(APPLICATION_REVIEW)).await?;
        let result = applications::list_assigned_workflows(&mut tx, user, req.into_inner()).await?;
        commit(tx, result).await
    }

    async fn save_workflow(&self, req: Request<WorkflowSave>) -> Reply<ApplicationWorkflow> {
        let (mut tx, user) = self.user(req.metadata(), Some(APPLICATION_MANAGE)).await?;
        let request = telemetry::request_id(req.metadata());
        let result = applications::save_workflow(&mut tx, req.into_inner()).await?;
        audit(
            &mut tx,
            request,
            Some(user),
            None,
            "applications.workflow_saved",
            "application_workflow",
            result.id,
        )
        .await?;
        commit(tx, result).await
    }

    async fn list_workflow_history(
        &self,
        req: Request<WorkflowHistoryQuery>,
    ) -> Reply<WorkflowPage> {
        let (mut tx, _) = self.user(req.metadata(), Some(APPLICATION_MANAGE)).await?;
        let result = applications::workflow_history(&mut tx, req.into_inner()).await?;
        commit(tx, result).await
    }

    async fn submit_application(&self, req: Request<ApplicationSubmit>) -> Reply<Application> {
        let (mut tx, user) = self.user(req.metadata(), None).await?;
        let request = telemetry::request_id(req.metadata());
        let result = applications::submit(&mut tx, user, req.into_inner()).await?;
        audit(
            &mut tx,
            request,
            Some(user),
            None,
            "applications.submitted",
            "application",
            result.id,
        )
        .await?;
        commit(tx, result).await
    }

    async fn list_own_applications(
        &self,
        req: Request<WorkflowPageQuery>,
    ) -> Reply<ApplicationPage> {
        let (mut tx, user) = self.user(req.metadata(), None).await?;
        let result = applications::list_own(&mut tx, user, req.into_inner()).await?;
        commit(tx, result).await
    }

    async fn get_own_application(&self, req: Request<WorkflowTarget>) -> Reply<Application> {
        let (mut tx, user) = self.user(req.metadata(), None).await?;
        let result = applications::get_own(&mut tx, user, req.into_inner().id).await?;
        commit(tx, result).await
    }

    async fn list_own_application_history(
        &self,
        req: Request<WorkflowHistoryQuery>,
    ) -> Reply<ApplicationHistoryPage> {
        let (mut tx, user) = self.user(req.metadata(), None).await?;
        let result = applications::history(&mut tx, user, false, req.into_inner()).await?;
        commit(tx, result).await
    }

    async fn cancel_application(&self, req: Request<ApplicationDecision>) -> Reply<Application> {
        let (mut tx, user) = self.user(req.metadata(), None).await?;
        let request = telemetry::request_id(req.metadata());
        let result = applications::decide(&mut tx, user, false, req.into_inner()).await?;
        audit(
            &mut tx,
            request,
            Some(user),
            None,
            "applications.cancelled",
            "application",
            result.id,
        )
        .await?;
        commit(tx, result).await
    }

    async fn list_review_applications(
        &self,
        req: Request<WorkflowHistoryQuery>,
    ) -> Reply<ApplicationPage> {
        let (mut tx, user) = self.user(req.metadata(), Some(APPLICATION_REVIEW)).await?;
        let result = applications::list_review(&mut tx, user, req.into_inner()).await?;
        commit(tx, result).await
    }

    async fn decide_application(&self, req: Request<ApplicationDecision>) -> Reply<Application> {
        let (mut tx, user) = self.user(req.metadata(), Some(APPLICATION_REVIEW)).await?;
        let request = telemetry::request_id(req.metadata());
        let result = applications::decide(&mut tx, user, true, req.into_inner()).await?;
        audit(
            &mut tx,
            request,
            Some(user),
            None,
            "applications.decided",
            "application",
            result.id,
        )
        .await?;
        commit(tx, result).await
    }

    async fn list_review_application_history(
        &self,
        req: Request<WorkflowHistoryQuery>,
    ) -> Reply<ApplicationHistoryPage> {
        let (mut tx, user) = self.user(req.metadata(), Some(APPLICATION_REVIEW)).await?;
        let result = applications::history(&mut tx, user, true, req.into_inner()).await?;
        commit(tx, result).await
    }
}
