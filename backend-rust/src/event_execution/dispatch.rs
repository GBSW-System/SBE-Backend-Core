//! 발행 대기 이벤트를 구독 서비스의 작업으로 전환하고 기한이 지난 작업 리스를 회수한다.

use super::{CLASS_CHANGED, DELIVERY, retry};
use crate::{database::Database, telemetry};
use serde::{Deserialize, Serialize};
use sqlx::{Acquire, PgPool, types::Json};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// 학급 이동 이벤트 버전 1에서 작업 수신자에게 전달하는 허용 필드만 담는다.
#[derive(Deserialize, Serialize)]
struct ClassChanged {
    student_id: i64,
    academic_year: i32,
    previous_class_id: Option<i64>,
    class_id: Option<i64>,
    revision: i64,
}

impl ClassChanged {
    /// 학생과 학급 식별자·리비전은 양수인지, 학년도가 지원 범위에 드는지 확인한다.
    fn valid(&self) -> bool {
        self.student_id > 0
            && (0..=65535).contains(&self.academic_year)
            && self.previous_class_id.is_none_or(|id| id > 0)
            && self.class_id.is_none_or(|id| id > 0)
            && (self.class_id.is_some() || self.previous_class_id.is_some())
            && self.revision > 0
    }
}

/// 작업으로 발행할 아웃박스 행의 ID, 이벤트 버전과 JSON 본문이다.
#[derive(sqlx::FromRow)]
struct Event {
    id: i64,
    event_version: i32,
    payload: Json<serde_json::Value>,
}

/// 잠글 수 있는 발행 대기 행 한 건을 처리한다. 구독자별 작업 생성과 발행 표시를 함께 커밋하며 대상 행이 없으면 false를 반환한다.
pub(super) async fn dispatch_one(pool: &PgPool) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let event: Option<Event> = sqlx::query_as(
        "SELECT id, event_version, payload FROM event_outbox
         WHERE event_type=$1 AND service_id IS NULL AND aggregate_type='enrollment'
           AND status='PENDING' AND available_at <= statement_timestamp()
         ORDER BY id LIMIT 1 FOR UPDATE SKIP LOCKED",
    )
    .bind(CLASS_CHANGED)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(event) = event else { return Ok(false) };
    let payload = serde_json::from_value::<ClassChanged>(event.payload.0)
        .ok()
        .filter(ClassChanged::valid);
    match (event.event_version, payload) {
        (v, Some(payload))
            if (v == 1 && payload.class_id.is_some()) || (v == 2 && payload.class_id.is_none()) =>
        {
            // 작업 생성만 되돌릴 수 있도록 savepoint를 두고, 실패 횟수는 바깥 트랜잭션에 남긴다.
            let mut savepoint = tx.begin().await?;
            let delivery = sqlx::query(
                "WITH recipients AS (
                    SELECT sub.service_id,e.created_at FROM event_subscriptions sub
                    JOIN services s ON s.id=sub.service_id
                    JOIN event_outbox e ON e.id=$1
                    WHERE s.status='ACTIVE' AND sub.event_type=$2 AND sub.subscribed_at <= e.created_at
                    AND NOT EXISTS (SELECT 1 FROM processed_events p WHERE p.consumer_code='service:' || sub.service_id::text AND p.event_id=e.event_id)
                    ORDER BY sub.service_id FOR SHARE OF sub,s
                 )
                 INSERT INTO jobs (service_id, job_type, payload, source_outbox_id)
                 SELECT service_id, $3, filtered.body, $1 FROM recipients
                 CROSS JOIN LATERAL (SELECT scoped_class_event(service_id, $4::jsonb, recipients.created_at) AS body) filtered
                 WHERE filtered.body IS NOT NULL
                 ON CONFLICT (service_id, source_outbox_id) DO NOTHING",
            ).bind(event.id).bind(CLASS_CHANGED).bind(DELIVERY).bind(Json(payload)).execute(&mut *savepoint).await;
            match delivery {
                Ok(_) => {
                    savepoint.commit().await?;
                    sqlx::query(
                        "UPDATE event_outbox SET status='PUBLISHED', attempts=attempts+1,
                        published_at=clock_timestamp(),last_error=NULL WHERE id=$1",
                    )
                    .bind(event.id)
                    .execute(&mut *tx)
                    .await?;
                }
                Err(error) => {
                    savepoint.rollback().await?;
                    telemetry::log_db_error("event.fanout", None, None, &error);
                    sqlx::query("UPDATE event_outbox SET attempts=attempts+1,
                        status=(CASE WHEN attempts+1 >= max_attempts THEN 'DEAD_LETTER' ELSE 'PENDING' END)::event_outbox_status_type,
                        available_at=clock_timestamp()+power(2,LEAST(attempts,6))*interval '1 second',
                        last_error='DELIVERY_FAILURE' WHERE id=$1")
                        .bind(event.id).execute(&mut *tx).await?;
                }
            }
        }
        _ => {
            sqlx::query("UPDATE event_outbox SET status='DEAD_LETTER', attempts=attempts+1, last_error='UNSUPPORTED_EVENT' WHERE id=$1")
                .bind(event.id).execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    Ok(true)
}

/// 기한이 지난 실행 작업 한 건을 잠가 리스 만료로 기록하고 재시도 정책을 적용한다. 처리할 행이 없으면 false다.
pub(super) async fn expire_one(pool: &PgPool) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let job: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM jobs WHERE (source_outbox_id IS NOT NULL OR schedule_key IS NOT NULL)
         AND status='RUNNING' AND lease_until <= clock_timestamp()
         ORDER BY lease_until, id LIMIT 1 FOR UPDATE SKIP LOCKED",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(id) = job else { return Ok(false) };
    retry(&mut tx, id, true).await?;
    tx.commit().await?;
    Ok(true)
}

/// 이벤트 발행과 리스 회수를 반복한다. 처리할 작업이 없으면 250ms 대기하고, 취소 신호가 오면 대기 중이거나 DB 작업 중이어도 루프를 끝낸다.
pub async fn run(db: Database, stop: CancellationToken) {
    let mut maintenance = tokio::time::interval(Duration::from_secs(60));
    maintenance.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        if stop.is_cancelled() {
            break;
        }
        let tick = async {
            let expired = expire_one(db.pool()).await?;
            Ok::<_, sqlx::Error>(dispatch_one(db.pool()).await? || expired)
        };
        let ready = tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            _ = maintenance.tick() => {
                if let Err(error) = purge_expired(db.pool()).await {
                    telemetry::log_db_error("academic.maintenance", None, None, &error);
                }
                false
            }
            result = tick => match result {
                Ok(ready) => ready,
                Err(error) => {
                    telemetry::log_db_error("event.dispatch", None, None, &error);
                    false
                }
            }
        };
        if !ready {
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
    }
}

/// 만료된 개인정보와 예약 이력을 작은 배치로 정리한다. 신규 요청 없이도 주기적으로 실행된다.
pub(super) async fn purge_expired(pool: &PgPool) -> Result<(), sqlx::Error> {
    let overdue: Option<i64> = sqlx::query_scalar("SELECT extract(epoch FROM statement_timestamp()-min(expires_at))::bigint FROM academic_batch_previews WHERE result IS NULL AND expires_at<=statement_timestamp()").fetch_one(pool).await?;
    if let Some(seconds) = overdue.filter(|v| *v >= 120) {
        tracing::warn!(
            event = "academic.preview_cleanup_lag",
            seconds,
            "만료된 미리보기 정리 지연"
        );
    }
    for sql in [
        "DELETE FROM academic_batch_previews WHERE id IN (SELECT id FROM academic_batch_previews WHERE expires_at<=statement_timestamp() AND (result IS NULL OR expires_at<statement_timestamp()-interval '30 days') ORDER BY expires_at LIMIT 500 FOR UPDATE SKIP LOCKED)",
        "DELETE FROM user_delegations WHERE token_hash IN (SELECT token_hash FROM user_delegations WHERE expires_at<=statement_timestamp() ORDER BY expires_at LIMIT 500 FOR UPDATE SKIP LOCKED)",
        "DELETE FROM roster_snapshots WHERE id IN (SELECT id FROM roster_snapshots WHERE expires_at<=statement_timestamp() ORDER BY expires_at LIMIT 500 FOR UPDATE SKIP LOCKED)",
        "DELETE FROM roster_changes WHERE cursor_value IN (SELECT cursor_value FROM roster_changes WHERE recorded_at<statement_timestamp()-interval '8 days' AND cursor_value<=COALESCE((SELECT min(watermark) FROM roster_snapshots WHERE expires_at>statement_timestamp()),(SELECT cursor_value FROM roster_stream_clock WHERE singleton)) ORDER BY cursor_value LIMIT 500 FOR UPDATE SKIP LOCKED)",
        "UPDATE jobs SET status='CANCELLED',completed_at=clock_timestamp(),payload='{}' WHERE id IN (SELECT id FROM jobs WHERE source_outbox_id IS NOT NULL AND status='PENDING' AND scoped_class_event(service_id,payload,created_at) IS NULL ORDER BY id LIMIT 500 FOR UPDATE SKIP LOCKED)",
        "DELETE FROM jobs WHERE id IN (SELECT id FROM jobs WHERE schedule_key IS NOT NULL AND status IN ('COMPLETED','FAILED','CANCELLED','DEAD_LETTER') AND completed_at<statement_timestamp()-interval '30 days' ORDER BY completed_at LIMIT 500 FOR UPDATE SKIP LOCKED)",
    ] {
        sqlx::query(sql).execute(pool).await?;
    }
    Ok(())
}
