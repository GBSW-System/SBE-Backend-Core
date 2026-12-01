//! 시간표 서비스의 전용 DB와 events.consume 계정으로 실행한다.
//! SBE_API_URL, SBE_SERVICE_TOKEN, TIMETABLE_DATABASE_URL을 설정하고
//! cargo run --example timetable_consumer 를 실행한다. --once는 작업 한 건만 확인한다.
#[path = "support/core_url.rs"]
mod core_url;

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use sqlx::PgPool;
use std::{env, time::Duration};
use uuid::Uuid;

/// 코어에서 수령한 작업 ID, 리스 토큰과 처리할 이벤트 버전·본문이다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Delivery {
    job_id: i64,
    lease_token: String,
    event_type: String,
    event_version: i32,
    event_id: Option<Uuid>,
    payload: serde_json::Value,
}

/// 시간표 서비스가 반 배정 갱신에 사용하는 학생, 학년도, 학급 및 리비전이다.
#[derive(Deserialize)]
struct Placement {
    student_id: i64,
    academic_year: i32,
    class_id: Option<i64>,
    revision: i64,
}

/// 지원하는 반 이동 이벤트인지 검사하고 이벤트 ID와 학급 배정을 같은 트랜잭션에 쓴다. 중복 이벤트와 더 오래된 배정은 건너뛴다.
async fn apply(pool: &PgPool, delivery: &Delivery) -> Result<()> {
    ensure!(
        delivery.event_type == "academic.student.class_changed"
            && matches!(delivery.event_version, 1 | 2),
        "지원하지 않는 시간표 이벤트입니다."
    );
    let event_id = delivery.event_id.context("이벤트 ID가 필요합니다.")?;
    let p = serde_json::from_value::<Placement>(delivery.payload.clone())?;
    ensure!(
        p.student_id > 0
            && p.revision > 0
            && (1..=9999).contains(&p.academic_year)
            && match delivery.event_version {
                1 => p.class_id.is_some_and(|id| id > 0),
                2 => p.class_id.is_none(),
                _ => false,
            },
        "유효하지 않은 학급 변경입니다."
    );
    let mut tx = pool.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO received_class_events (event_id) VALUES ($1) ON CONFLICT DO NOTHING",
    )
    .bind(event_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if inserted == 1 {
        // 반 이동 이벤트가 거꾸로 도착해도 가장 최근 리비전의 반 배정을 유지한다.
        sqlx::query(
            "INSERT INTO timetable_placements (student_id, academic_year, class_id, revision)
                     VALUES ($1,$2,$3,$4) ON CONFLICT (student_id,academic_year)
                     DO UPDATE SET class_id=EXCLUDED.class_id, revision=EXCLUDED.revision, needs_reconciliation=false
                     WHERE timetable_placements.revision < EXCLUDED.revision OR
                       (timetable_placements.needs_reconciliation AND timetable_placements.revision=EXCLUDED.revision)",
        )
        .bind(p.student_id)
        .bind(p.academic_year)
        .bind(p.class_id)
        .bind(p.revision)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// 작업을 한 건 수령해 로컬 반영 결과에 따라 ack 또는 nack를 보낸다. 코어에 받을 작업이 없으면 false를 반환한다.
async fn process_one(client: &Client, base: &Url, token: &str, pool: &PgPool) -> Result<bool> {
    let response = client
        .post(base.join("service-account/jobs/claim")?)
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?;
    if response.status() == StatusCode::NO_CONTENT {
        return Ok(false);
    }
    let delivery: Delivery = response.json().await?;
    // 커밋 후 ACK가 유실되면 같은 eventId가 재전달된다. 다음 처리도 안전하다.
    let receipt = match apply(pool, &delivery).await {
        Ok(()) => "ack",
        Err(_) => {
            eprintln!(
                "작업 {}을 반영하지 못해 재시도를 요청합니다.",
                delivery.job_id
            );
            "nack"
        }
    };
    let path = format!("service-account/jobs/{}/{receipt}", delivery.job_id);
    let response = client
        .post(base.join(&path)?)
        .bearer_auth(token)
        .json(&serde_json::json!({"leaseToken": delivery.lease_token}))
        .send()
        .await?;
    if response.status() != StatusCode::CONFLICT {
        response.error_for_status()?;
    }
    Ok(true)
}

/// 시간표 DB의 마이그레이션을 적용한 뒤 코어에서 이벤트를 수령한다. 단발 옵션에서는 한 번 확인하고 종료한다.
#[tokio::main]
async fn main() -> Result<()> {
    let once = match env::args().nth(1).as_deref() {
        None => false,
        Some("--once") => true,
        _ => bail!("사용법: timetable_consumer [--once]"),
    };
    let base = core_url::core_api_base(&env::var("SBE_API_URL")?)?;
    let token = env::var("SBE_SERVICE_TOKEN")?;
    let db = PgPool::connect(&env::var("TIMETABLE_DATABASE_URL")?).await?;
    sqlx::migrate!("./examples/timetable_migrations")
        .run(&db)
        .await?;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()?;
    loop {
        let received = process_one(&client, &base, &token, &db).await?;
        if once {
            return Ok(());
        }
        if !received {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 지정한 리비전과 학급 ID가 담긴 버전 1 학급 변경 작업을 테스트용으로 만든다.
    fn event(revision: i64, class_id: i64) -> Delivery {
        Delivery {
            job_id: 1,
            lease_token: String::new(),
            event_type: "academic.student.class_changed".into(),
            event_version: 1,
            event_id: Some(Uuid::new_v4()),
            payload: serde_json::json!({"student_id":7,"academic_year":2026,"class_id":class_id,"revision":revision}),
        }
    }

    /// 같은 이벤트를 다시 받거나 낮은 리비전의 반 이동이 나중에 도착해도 현재 반 배정이 유지되는지 확인한다.
    #[sqlx::test(migrations = "./examples/timetable_migrations")]
    async fn replay_and_late_delivery_preserve_current_class(pool: PgPool) -> Result<()> {
        let newer = event(2, 12);
        let older = event(1, 11);
        tokio::try_join!(apply(&pool, &newer), apply(&pool, &newer))?;
        apply(&pool, &older).await?;
        let current: (i64, i64) =
            sqlx::query_as("SELECT revision,class_id FROM timetable_placements")
                .fetch_one(&pool)
                .await?;
        assert_eq!(current, (2, 12));
        let invalid = event(3, 0);
        assert!(apply(&pool, &invalid).await.is_err());
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM received_class_events")
            .fetch_one(&pool)
            .await?;
        assert_eq!(count, 2);
        let mut removal = event(4, 12);
        removal.event_version = 2;
        removal.payload["class_id"] = serde_json::Value::Null;
        apply(&pool, &removal).await?;
        apply(&pool, &event(3, 13)).await?;
        assert_eq!(
            sqlx::query_as::<_, (i64, Option<i64>)>(
                "SELECT revision,class_id FROM timetable_placements"
            )
            .fetch_one(&pool)
            .await?,
            (4, None)
        );
        Ok(())
    }
}
