//! 서비스 계정이 작업을 예약·취소하거나 한 건씩 임대받아 처리 결과를 기록하는 gRPC 인터페이스다.

mod dispatch;
pub use dispatch::run;

use crate::{
    database::Database,
    rpc::execution::{event_execution_server::EventExecution as ExecutionRpc, *},
    school_services::{require_service, require_service_account},
    security_support::{bearer_hash, require_global},
    telemetry,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use time::OffsetDateTime;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Postgres, Transaction};
use tonic::{Request, Response, Status};
use uuid::Uuid;

pub(crate) const CLASS_CHANGED: &str = "academic.student.class_changed";
const DELIVERY: &str = "school.event.delivery";
const TASK: &str = "service.task";

/// 구독 관리, 예약 작업, 작업자 임대를 같은 PostgreSQL 저장소에 연결하는 핸들러다.
pub(crate) struct EventExecution {
    db: Database,
}

/// DB 오류의 종류를 서버에 기록하고 gRPC 호출자에게 작업 처리 실패를 알린다.
fn db_error(error: sqlx::Error) -> Status {
    telemetry::log_db_error("event.execution", None, None, &error);
    Status::internal("작업을 처리할 수 없습니다.")
}

/// 요청의 작업 식별자가 양수인지 확인해 검증된 ID를 반환한다.
fn job_id(id: i64) -> Result<i64, Status> {
    if id <= 0 {
        Err(Status::invalid_argument("작업 ID는 양수여야 합니다."))
    } else {
        Ok(id)
    }
}

/// 작업 키와 멱등 키가 길이 제한을 지키고 영숫자 또는 허용한 구분자로만 구성되는지 검사한다.
fn valid_key(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b':'))
}

/// 리스 소유권 검사에 사용할 SHA-256 해시를 패딩 없는 URL 안전 Base64로 인코딩한다.
fn receipt_hash(token: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()))
}

impl EventExecution {
    /// RPC 핸들러가 사용할 DB 핸들을 받는다.
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }

    /// 호출자의 서비스 계정에 요청한 범위가 있는지 확인하고 트랜잭션과 소유 서비스 ID를 반환한다.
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

    /// 작업 행을 잠근 뒤 영수증의 소유권과 만료 시각을 검사한다. 성공 응답은 완료와 소비 이력을, 실패 응답은 재시도 상태를 기록한다.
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

/// 해당 서비스의 작업만 행 잠금으로 확보하고 현재 상태를 읽는다. 예약 작업 전용 호출에서는 이벤트 전달 작업을 제외한다.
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

/// 실패·만료를 현재 시도 이력에 남기고 지수 백오프로 다음 시각을 산정한다. 시도를 모두 사용한 작업은 최종 실패로 보낸다.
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
    /// 서비스의 학급 변경 이벤트 구독을 설정한다. 해제 시 해당 구독에 남은 전달 작업을 취소해 기존 작업자의 리스도 끝낸다.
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
        let active: bool = sqlx::query_scalar(
            "SELECT status='ACTIVE' FROM services WHERE id=$1 FOR NO KEY UPDATE",
        )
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

    /// 예약 시각과 작업 키를 검증한다. 같은 서비스의 멱등 키로 같은 요청을 반복하면 같은 작업 ID를, 내용이 달라지면 충돌을 반환한다.
    async fn schedule_task(
        &self,
        request: Request<ScheduleTaskRequest>,
    ) -> Result<Response<JobId>, Status> {
        let (mut tx, service) = self.worker(request.metadata(), "jobs.schedule").await?;
        let req = request.into_inner();
        let scheduled = req
            .run_at_unix_seconds
            .filter(|&v| (0..=253402300799).contains(&v))
            .and_then(|v| OffsetDateTime::from_unix_timestamp(v).ok())
            .ok_or_else(|| Status::invalid_argument("예약 시각은 Unix 초 단위입니다."))?;
        if !valid_key(&req.task_key, 64) || !valid_key(&req.idempotency_key, 128) {
            return Err(Status::invalid_argument(
                "작업·멱등 키 형식이 유효하지 않습니다.",
            ));
        }
        let payload = serde_json::json!({"taskKey":req.task_key});
        // 같은 서비스의 두 신규 예약이 동시에 남은 한 칸을 차지할 수 없도록 직렬화한다.
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('jobs.schedule:'||$1::bigint::text,0))",
        )
        .bind(service)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        let existing:Option<(i64, bool)>=sqlx::query_as("SELECT id,payload=$3 AND scheduled_for=$4 FROM jobs WHERE service_id=$1 AND schedule_key=$2")
            .bind(service).bind(&req.idempotency_key).bind(&payload).bind(scheduled).fetch_optional(&mut *tx).await.map_err(db_error)?;
        let id = match existing {
            Some((id, true)) => id,
            Some(_) => {
                return Err(Status::aborted(
                    "같은 멱등 키로 다른 작업이 예약되었습니다.",
                ));
            }
            None => {
                if scheduled > OffsetDateTime::now_utc() + time::Duration::days(30) {
                    return Err(Status::invalid_argument("예약 가능 기간은 30일입니다."));
                }
                let (pending, daily):(i64,i64)=sqlx::query_as("SELECT count(*) FILTER(WHERE status IN ('PENDING','RUNNING')),count(*) FILTER(WHERE created_at>statement_timestamp()-interval '1 day') FROM jobs WHERE service_id=$1 AND schedule_key IS NOT NULL AND (status IN ('PENDING','RUNNING') OR created_at>statement_timestamp()-interval '1 day')")
                    .bind(service).fetch_one(&mut *tx).await.map_err(db_error)?;
                if pending >= 256 || daily >= 1024 {
                    return Err(Status::resource_exhausted(
                        "서비스 예약 한도에 도달했습니다.",
                    ));
                }
                sqlx::query_scalar("INSERT INTO jobs(service_id,job_type,payload,schedule_key,available_at,scheduled_for)
                    VALUES ($1,$2,$3,$4,GREATEST(statement_timestamp(),$5),$5) RETURNING id")
                    .bind(service).bind(TASK).bind(&payload).bind(&req.idempotency_key).bind(scheduled).fetch_one(&mut *tx).await.map_err(db_error)?
            }
        };
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(JobId { job_id: id }))
    }

    /// 소유 서비스의 예약 작업을 취소하고 실행 중인 시도를 종료한다. 이미 취소한 요청을 반복해도 성공한다.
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

    /// 호출 서비스에서 지금 처리할 수 있는 작업 한 건에 리스를 발급한다. 작업이 없으면 응답의 job 필드를 비워 둔다.
    async fn claim_job(&self, request: Request<()>) -> Result<Response<ClaimJobResponse>, Status> {
        let rid = telemetry::request_id(request.metadata());
        let hash = bearer_hash(request.metadata())?;
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        let account = require_service_account(&mut tx, &hash, "events.consume").await?;
        let service = account.service_id;
        sqlx::query(
            "INSERT INTO service_dispatch_state(service_id) VALUES ($1) ON CONFLICT DO NOTHING",
        )
        .bind(service)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        let last: bool = sqlx::query_scalar(
            "SELECT last_was_event FROM service_dispatch_state WHERE service_id=$1 FOR UPDATE",
        )
        .bind(service)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        let lease_token = Uuid::new_v4().to_string();
        let job: Option<Claimed> = sqlx::query_as(include_str!("event_execution/claim.sql"))
            .bind(service)
            .bind(receipt_hash(&lease_token))
            .bind(account.account_id)
            .bind(last)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
        if let Some(j) = job.as_ref().filter(|j| j.event_id.is_some()) {
            sqlx::query("INSERT INTO audit_logs(request_id,service_id,actor_type,actor_service_account_id,event_type,action,resource_type,resource_id,result,data)
                VALUES($1,$2,'SERVICE',$3,'ACCESS','event.class_claimed','academic_event',$4,'SUCCESS',jsonb_build_object('attempt',$5::bigint,'jobId',$6::bigint))")
                .bind(rid.to_string()).bind(service).bind(account.account_id).bind(&j.event_id).bind(j.attempts).bind(j.id).execute(&mut *tx).await.map_err(db_error)?;
        }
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

    /// 리스 영수증을 검사한 후 현재 작업과 시도를 성공으로 기록한다. 같은 리스의 완료 통보는 안전하게 반복할 수 있다.
    async fn ack_job(&self, request: Request<JobReceipt>) -> Result<Response<()>, Status> {
        self.finish(request, true).await
    }
    /// 현재 리스 소유자가 보낸 실패를 기록하고 남은 시도 횟수에 따라 대기열 또는 최종 실패 상태로 옮긴다.
    async fn nack_job(&self, request: Request<JobReceipt>) -> Result<Response<()>, Status> {
        self.finish(request, false).await
    }

    /// 소비 권한이 있는 호출자에게 자신이 소유한 작업의 상태, 시도 횟수와 실행 가능 시각을 반환한다.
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

/// 작업 임대 SQL이 반환한 이벤트 식별 정보, 전달할 JSON, 시도 번호와 만료 시각이다.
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
