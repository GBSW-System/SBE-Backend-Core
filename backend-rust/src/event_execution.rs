mod dispatch;
pub use dispatch::run;

use crate::{
    database::Database,
    rpc::execution::{event_execution_server::EventExecution as ExecutionRpc, *},
    school_services::require_service,
    security_support::{bearer_hash, require_global},
    telemetry,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Postgres, Transaction};
use tonic::{Request, Response, Status};
use uuid::Uuid;

pub(crate) const CLASS_CHANGED: &str = "academic.student.class_changed";
const DELIVERY: &str = "school.event.delivery";
const TASK: &str = "service.task";

pub(crate) struct EventExecution {
    db: Database,
}

fn db_error(error: sqlx::Error) -> Status {
    telemetry::log_db_error("event.execution", None, None, &error);
    Status::internal("작업을 처리할 수 없습니다.")
}

fn job_id(id: i64) -> Result<i64, Status> {
    if id <= 0 {
        Err(Status::invalid_argument("작업 ID는 양수여야 합니다."))
    } else {
        Ok(id)
    }
}

fn valid_key(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b':'))
}

fn receipt_hash(token: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()))
}

impl EventExecution {
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }

    async fn worker(
        &self,
        metadata: &tonic::metadata::MetadataMap,
        scope: &str,
    ) -> Result<(Transaction<'_, Postgres>, i64), Status> {
        let hash = bearer_hash(metadata)?;
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        let service = require_service(&mut tx, &hash, scope).await?;
        Ok((tx, service))
    }

    async fn finish(
        &self,
        request: Request<JobReceipt>,
        ack: bool,
    ) -> Result<Response<()>, Status> {
        let (mut tx, service) = self.worker(request.metadata(), "events.consume").await?;
        let receipt = request.into_inner();
        let id = job_id(receipt.job_id)?;
        if Uuid::parse_str(&receipt.lease_token).is_err() {
            return Err(Status::invalid_argument("리스 토큰 형식이 잘못되었습니다."));
        }
        // 행 잠금을 획득한 후 DB 현재 시각으로 리스를 다시 검사한다.
        lock_job(&mut tx, service, id, false).await?;
        let (state, owned, live): (String, bool, bool) = sqlx::query_as(
            "SELECT status::text, worker_id IS NOT DISTINCT FROM $2,
                    COALESCE(lease_until > clock_timestamp(), false) FROM jobs WHERE id=$1",
        )
        .bind(id)
        .bind(receipt_hash(&receipt.lease_token))
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        if !owned {
            return Err(Status::aborted("작업 리스가 바뀌었습니다."));
        }
        if state == "COMPLETED" && ack {
            return Ok(Response::new(()));
        }
        if state != "RUNNING" || !live {
            return Err(Status::aborted("작업 리스가 만료되었습니다."));
        }

        if ack {
            sqlx::query(
                "WITH finished AS (UPDATE jobs SET status='COMPLETED', completed_at=clock_timestamp(), lease_until=NULL
                 WHERE id=$1 RETURNING id,attempts,service_id,source_outbox_id),
                 received AS (
                     INSERT INTO processed_events(consumer_code,event_id)
                     SELECT 'service:' || j.service_id::text,e.event_id FROM finished j
                     JOIN event_outbox e ON e.id=j.source_outbox_id
                     ON CONFLICT DO NOTHING
                 )
                 UPDATE job_attempts a SET status='SUCCESS',finished_at=clock_timestamp() FROM finished j
                 WHERE a.job_id=j.id AND a.attempt_number=j.attempts"
            ).bind(id).execute(&mut *tx).await.map_err(db_error)?;
        } else {
            retry(&mut tx, id, false).await.map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(()))
    }
}

async fn lock_job(
    db: &mut PgConnection,
    service: i64,
    id: i64,
    scheduled_only: bool,
) -> Result<String, Status> {
    sqlx::query_scalar(
        "SELECT status::text FROM jobs WHERE service_id=$1 AND id=$2
        AND (schedule_key IS NOT NULL OR (NOT $3 AND source_outbox_id IS NOT NULL)) FOR UPDATE",
    )
    .bind(service)
    .bind(id)
    .bind(scheduled_only)
    .fetch_optional(db)
    .await
    .map_err(db_error)?
    .ok_or_else(|| Status::not_found("작업을 찾을 수 없습니다."))
}

async fn retry(db: &mut PgConnection, id: i64, expired: bool) -> Result<(), sqlx::Error> {
    // 시도 횟수는 claim에서만 증가한다. 마지막 실패는 재예약하지 않는다.
    sqlx::query(
        "WITH changed AS (
            UPDATE jobs SET status=(CASE WHEN attempts>=max_attempts THEN 'DEAD_LETTER' ELSE 'PENDING' END)::jobs_status_type,
                available_at=clock_timestamp() + power(2, LEAST(attempts - 1, 6)) * interval '1 second',
                completed_at=CASE WHEN attempts>=max_attempts THEN clock_timestamp() END,
                worker_id=NULL, lease_until=NULL, last_error=$2 WHERE id=$1 RETURNING id,attempts
         )
         UPDATE job_attempts a SET status=$3::job_attempts_status_type, error_code=$2,
                finished_at=clock_timestamp() FROM changed j WHERE a.job_id=j.id AND a.attempt_number=j.attempts"
    ).bind(id).bind(if expired {"LEASE_EXPIRED"} else {"WORKER_RETRY"})
     .bind(if expired {"TIMEOUT"} else {"FAILED"}).execute(db).await?;
    Ok(())
}

#[tonic::async_trait]
impl ExecutionRpc for EventExecution {
    async fn set_subscription(
        &self,
        request: Request<SetSubscriptionRequest>,
    ) -> Result<Response<()>, Status> {
        let hash = bearer_hash(request.metadata())?;
        let req_id = telemetry::request_id(request.metadata());
        let req = request.into_inner();
        if req.event_type != CLASS_CHANGED || req.service_id <= 0 {
            return Err(Status::invalid_argument(
                "서비스 또는 이벤트 유형이 유효하지 않습니다.",
            ));
        }
        let enabled = req
            .enabled
            .ok_or_else(|| Status::invalid_argument("구독 여부가 필요합니다."))?;
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        let actor = require_global(&mut tx, &hash, "core.services.manage").await?;
        let active: bool =
            sqlx::query_scalar("SELECT status='ACTIVE' FROM services WHERE id=$1 FOR NO KEY UPDATE")
                .bind(req.service_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?
                .ok_or_else(|| Status::not_found("서비스를 찾을 수 없습니다."))?;
        if enabled && !active {
            return Err(Status::failed_precondition(
                "활성화된 서비스만 구독할 수 있습니다.",
            ));
        }
        let changed = if enabled {
            sqlx::query("INSERT INTO event_subscriptions (service_id,event_type) VALUES ($1,$2) ON CONFLICT DO NOTHING")
                .bind(req.service_id).bind(CLASS_CHANGED).execute(&mut *tx).await.map_err(db_error)?.rows_affected()
        } else {
            let n = sqlx::query(
                "DELETE FROM event_subscriptions WHERE service_id=$1 AND event_type=$2",
            )
            .bind(req.service_id)
            .bind(CLASS_CHANGED)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?
            .rows_affected();
            // 이미 가져간 작업의 리스도 함께 무효화한다. 재구독 시 이전 작업은 다시 열리지 않는다.
            sqlx::query(
                "WITH cancelled AS (
                   UPDATE jobs j SET status='CANCELLED',lease_until=NULL,worker_id=NULL,completed_at=clock_timestamp()
                   FROM event_outbox e WHERE j.service_id=$1 AND j.source_outbox_id=e.id AND e.event_type=$2
                     AND j.status IN ('PENDING','RUNNING') RETURNING j.id,j.attempts
                 ) UPDATE job_attempts a SET status='CANCELLED',finished_at=clock_timestamp() FROM cancelled j
                   WHERE a.job_id=j.id AND a.attempt_number=j.attempts AND a.status='RUNNING'"
            ).bind(req.service_id).bind(CLASS_CHANGED).execute(&mut *tx).await.map_err(db_error)?;
            n
        };
        if changed > 0 {
            sqlx::query("INSERT INTO audit_logs (request_id,service_id,actor_type,actor_user_id,event_type,action,resource_type,resource_id,result)
                VALUES ($1,$2,'USER',$3,'ADMINISTRATIVE',$4,'event_subscription',$5,'SUCCESS')")
                .bind(req_id.to_string()).bind(req.service_id).bind(actor)
                .bind(if enabled {"subscription.enabled"} else {"subscription.disabled"}).bind(CLASS_CHANGED)
                .execute(&mut *tx).await.map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(()))
    }

    async fn schedule_task(
        &self,
        request: Request<ScheduleTaskRequest>,
    ) -> Result<Response<JobId>, Status> {
        let (mut tx, service) = self.worker(request.metadata(), "jobs.schedule").await?;
        let req = request.into_inner();
        let scheduled = req
            .run_at_unix_seconds
            .filter(|&v| (0..=253402300799).contains(&v))
            .and_then(|v| DateTime::<Utc>::from_timestamp(v, 0))
            .ok_or_else(|| Status::invalid_argument("예약 시각은 Unix 초 단위입니다."))?;
        if !valid_key(&req.task_key, 64) || !valid_key(&req.idempotency_key, 128) {
            return Err(Status::invalid_argument(
                "작업·멱등 키 형식이 유효하지 않습니다.",
            ));
        }
        let payload = serde_json::json!({"taskKey":req.task_key});
        let id: Option<i64> = sqlx::query_scalar(
            "INSERT INTO jobs(service_id,job_type,payload,schedule_key,available_at,scheduled_for)
             VALUES ($1,$2,$3,$4,$5,$5) ON CONFLICT(service_id,schedule_key) DO NOTHING RETURNING id"
        ).bind(service).bind(TASK).bind(&payload).bind(&req.idempotency_key).bind(scheduled).fetch_optional(&mut *tx).await.map_err(db_error)?;
        let id = match id {
            Some(id) => id,
            None => sqlx::query_scalar(
                "SELECT id FROM jobs WHERE service_id=$1 AND schedule_key=$2 AND payload=$3 AND scheduled_for=$4"
            ).bind(service).bind(req.idempotency_key).bind(payload).bind(scheduled)
            .fetch_optional(&mut *tx).await.map_err(db_error)?.ok_or_else(|| Status::aborted("같은 멱등 키로 다른 작업이 예약되었습니다."))?,
        };
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(JobId { job_id: id }))
    }

    async fn cancel_task(&self, request: Request<JobId>) -> Result<Response<()>, Status> {
        let (mut tx, service) = self.worker(request.metadata(), "jobs.schedule").await?;
        let id = job_id(request.get_ref().job_id)?;
        let state = lock_job(&mut tx, service, id, true).await?;
        if state == "CANCELLED" {
            return Ok(Response::new(()));
        }
        if state != "PENDING" && state != "RUNNING" {
            return Err(Status::aborted("이미 끝난 작업입니다."));
        }
        sqlx::query(
            "WITH cancelled AS (UPDATE jobs SET status='CANCELLED', completed_at=clock_timestamp(),worker_id=NULL,lease_until=NULL
             WHERE id=$1 RETURNING id,attempts)
             UPDATE job_attempts a SET status='CANCELLED',finished_at=clock_timestamp() FROM cancelled j
               WHERE a.job_id=j.id AND a.attempt_number=j.attempts AND a.status='RUNNING'"
        ).bind(id).execute(&mut *tx).await.map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(()))
    }

    async fn claim_job(&self, request: Request<()>) -> Result<Response<ClaimJobResponse>, Status> {
        let (mut tx, service) = self.worker(request.metadata(), "events.consume").await?;
        let lease_token = Uuid::new_v4().to_string();
        let job: Option<Claimed> = sqlx::query_as(include_str!("event_execution/claim.sql"))
            .bind(service)
            .bind(receipt_hash(&lease_token))
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(ClaimJobResponse {
            job: job.map(|j| JobDelivery {
                job_id: j.id,
                event_type: j.event_type,
                event_version: j.event_version,
                event_id: j.event_id,
                payload_json: j.payload.to_string(),
                attempt: j.attempts,
                lease_token,
                lease_until_unix_seconds: j.lease_until,
            }),
        }))
    }

    async fn ack_job(&self, request: Request<JobReceipt>) -> Result<Response<()>, Status> {
        self.finish(request, true).await
    }
    async fn nack_job(&self, request: Request<JobReceipt>) -> Result<Response<()>, Status> {
        self.finish(request, false).await
    }

    async fn get_job(&self, request: Request<JobId>) -> Result<Response<JobStatus>, Status> {
        let (mut tx, service) = self.worker(request.metadata(), "events.consume").await?;
        let id = job_id(request.get_ref().job_id)?;
        let (status, attempts, max_attempts, available_at_unix_seconds) = sqlx::query_as(
            "SELECT status::text, attempts,max_attempts,floor(extract(epoch FROM available_at))::bigint FROM jobs
             WHERE id=$1 AND service_id=$2 AND (source_outbox_id IS NOT NULL OR schedule_key IS NOT NULL)"
        ).bind(id).bind(service).fetch_optional(&mut *tx).await.map_err(db_error)?
         .ok_or_else(|| Status::not_found("작업을 찾을 수 없습니다."))?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(JobStatus {
            job_id: id,
            status,
            attempts,
            max_attempts,
            available_at_unix_seconds,
        }))
    }
}

#[derive(sqlx::FromRow)]
struct Claimed {
    id: i64,
    event_type: String,
    event_version: i32,
    event_id: Option<String>,
    payload: serde_json::Value,
    attempts: i64,
    lease_until: i64,
}

#[cfg(test)]
mod tests;
