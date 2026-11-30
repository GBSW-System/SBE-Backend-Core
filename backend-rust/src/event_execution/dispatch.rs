use super::{CLASS_CHANGED, DELIVERY, retry};
use crate::{database::Database, telemetry};
use serde::{Deserialize, Serialize};
use sqlx::{Acquire, PgPool, types::Json};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

// 발행자가 새 필드를 추가해도 허용한 식별자와 리비전만 외부 서비스에 전달한다.
#[derive(Deserialize, Serialize)]
struct ClassChanged {
    student_id: i64,
    academic_year: i32,
    previous_class_id: Option<i64>,
    class_id: i64,
    revision: i64,
}

impl ClassChanged {
    fn valid(&self) -> bool {
        self.student_id > 0
            && (0..=65535).contains(&self.academic_year)
            && self.previous_class_id.is_none_or(|id| id > 0)
            && self.class_id > 0
            && self.revision > 0
    }
}

#[derive(sqlx::FromRow)]
struct Event {
    id: i64,
    event_version: i32,
    payload: Json<serde_json::Value>,
}

// 구독자별 작업과 발행 완료를 한 트랜잭션에서 저장한다.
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
        (1, Some(payload)) => {
            // 작업 생성만 되돌릴 수 있도록 savepoint를 두고, 실패 횟수는 바깥 트랜잭션에 남긴다.
            let mut savepoint = tx.begin().await?;
            let delivery = sqlx::query(
                "WITH recipients AS (
                    SELECT sub.service_id FROM event_subscriptions sub
                    JOIN services s ON s.id=sub.service_id
                    JOIN event_outbox e ON e.id=$1
                    WHERE s.status='ACTIVE' AND sub.event_type=$2 AND sub.subscribed_at <= e.created_at
                    AND NOT EXISTS (SELECT 1 FROM processed_events p WHERE p.consumer_code='service:' || sub.service_id::text AND p.event_id=e.event_id)
                    ORDER BY sub.service_id FOR SHARE OF sub
                 )
                 INSERT INTO jobs (service_id, job_type, payload, source_outbox_id)
                 SELECT service_id, $3, $4, $1 FROM recipients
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

pub async fn run(db: Database, stop: CancellationToken) {
    loop {
        if stop.is_cancelled() {
            break;
        }
        let tick = async {
            let expired = expire_one(db.pool()).await?;
            Ok::<_, sqlx::Error>(dispatch_one(db.pool()).await? || expired)
        };
        let ready = tokio::select! {
            _ = stop.cancelled() => break,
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
