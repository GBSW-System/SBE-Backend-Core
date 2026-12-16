//! 구독 시점부터의 발행, 리스 소유권, 예약 재시도와 실패 복구가 DB에 어떻게 남는지 검증한다.

use super::*;
use sqlx::PgPool;
use tonic::Code;

/// 테스트 RPC에 사용자 또는 서비스 계정의 Bearer 메타데이터를 넣는다.
fn auth<T>(token: &str, input: T) -> Request<T> {
    let mut r = Request::new(input);
    r.metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    r
}

/// 테스트할 서비스가 학급 변경 이벤트를 구독하거나 해제하는 요청을 만든다.
fn subscription(service_id: i64, enabled: bool) -> Request<SetSubscriptionRequest> {
    auth(
        "event-admin-fixture",
        SetSubscriptionRequest {
            service_id,
            event_type: CLASS_CHANGED.into(),
            enabled: Some(enabled),
        },
    )
}

/// 지정한 버전의 학급 변경 이벤트를 테스트 아웃박스에 추가한다.
async fn add_event(pool: &PgPool, version: i32) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar("INSERT INTO event_outbox (event_id,event_type,event_version,aggregate_type,aggregate_id,payload)
        VALUES ($1,$2,$3,'enrollment','55',$4) RETURNING id")
        .bind(Uuid::new_v4().to_string()).bind(CLASS_CHANGED).bind(version)
        .bind(serde_json::json!({"student_id":3,"academic_year":2026,"previous_class_id":null,"class_id":5,"revision":8,"private_note":"must be excluded"}))
        .fetch_one(pool).await?)
}

/// 작업을 수령한 응답의 ID와 리스 토큰을 가져와 완료·실패 통보용 영수증을 만든다.
fn receipt(job: &JobDelivery) -> JobReceipt {
    JobReceipt {
        job_id: job.job_id,
        lease_token: job.lease_token.clone(),
    }
}

/// 실행 시각과 멱등 키를 지정한 달력 동기화 예약 요청을 만든다.
fn schedule(when: i64, key: &str) -> ScheduleTaskRequest {
    ScheduleTaskRequest {
        task_key: "calendar.sync".into(),
        idempotency_key: key.into(),
        run_at_unix_seconds: Some(when),
    }
}

/// 이벤트 발행 시점에 맞는 구독자만 작업을 받고 재처리해도 같은 작업을 중복 소비하지 않는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("consumers"))]
async fn fanout_is_prospective_scoped_and_idempotent(pool: PgPool) -> anyhow::Result<()> {
    let api = EventExecution::new(Database::from_pool(pool.clone()));
    add_event(&pool, 1).await?;
    api.set_subscription(subscription(71, true)).await?;
    api.set_subscription(subscription(72, true)).await?;
    let id = add_event(&pool, 1).await?;
    dispatch::dispatch_one(&pool).await?;
    dispatch::dispatch_one(&pool).await?;
    // 재발행되어도 먼저 생성한 각 서비스의 작업은 한 번만 존재한다.
    sqlx::query("UPDATE event_outbox SET status='PENDING' WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    dispatch::dispatch_one(&pool).await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs")
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 2);
    let (a, b) = tokio::join!(
        api.claim_job(auth("timetable", ())),
        api.claim_job(auth("timetable", ()))
    );
    let jobs: Vec<_> = [a?, b?]
        .into_iter()
        .filter_map(|r| r.into_inner().job)
        .collect();
    assert_eq!(jobs.len(), 1);
    let job = &jobs[0];
    let payload: serde_json::Value = serde_json::from_str(&job.payload_json)?;
    assert_eq!(payload["student_id"], 3);
    assert_eq!(payload.as_object().unwrap().len(), 5);
    assert!(payload.get("private_note").is_none());
    assert_eq!(
        api.get_job(auth("dorm", JobId { job_id: job.job_id }))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    assert_eq!(
        api.ack_job(auth("dorm", receipt(job)))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    api.ack_job(auth("timetable", receipt(job))).await?;
    api.ack_job(auth("timetable", receipt(job))).await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM processed_events WHERE consumer_code='service:71'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(count, 1);
    let dorm = api
        .claim_job(auth("dorm", ()))
        .await?
        .into_inner()
        .job
        .unwrap();
    assert_eq!(dorm.event_id, job.event_id);
    api.set_subscription(subscription(72, false)).await?;
    assert_eq!(
        api.ack_job(auth("dorm", receipt(&dorm)))
            .await
            .unwrap_err()
            .code(),
        Code::Aborted
    );
    assert_eq!(
        api.get_job(auth(
            "dorm",
            JobId {
                job_id: dorm.job_id
            }
        ))
        .await?
        .into_inner()
        .status,
        "CANCELLED"
    );
    api.set_subscription(subscription(72, true)).await?;
    assert!(
        api.claim_job(auth("dorm", ()))
            .await?
            .into_inner()
            .job
            .is_none()
    );
    Ok(())
}

/// 기한을 넘긴 작업자의 이전 영수증이 새 시도를 완료할 수 없고 반복 실패가 최종 실패로 끝나는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("consumers"))]
async fn expired_worker_cannot_finish_another_attempt_and_failures_end_in_dlq(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = EventExecution::new(Database::from_pool(pool.clone()));
    let id = api
        .schedule_task(auth("timetable", schedule(1, "recover")))
        .await?
        .into_inner()
        .job_id;
    let first = api
        .claim_job(auth("timetable", ()))
        .await?
        .into_inner()
        .job
        .unwrap();
    sqlx::query("UPDATE jobs SET lease_until=now()-interval '1 second' WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    assert_eq!(
        api.ack_job(auth("timetable", receipt(&first)))
            .await
            .unwrap_err()
            .code(),
        Code::Aborted
    );
    assert!(dispatch::expire_one(&pool).await?);
    assert!(
        api.claim_job(auth("timetable", ()))
            .await?
            .into_inner()
            .job
            .is_none()
    );
    for attempt in 2..=3 {
        sqlx::query("UPDATE jobs SET available_at=now() WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await?;
        let next = api
            .claim_job(auth("timetable", ()))
            .await?
            .into_inner()
            .job
            .unwrap();
        assert_eq!(next.attempt, attempt);
        assert_ne!(first.lease_token, next.lease_token);
        assert_eq!(
            api.ack_job(auth("timetable", receipt(&first)))
                .await
                .unwrap_err()
                .code(),
            Code::Aborted
        );
        api.nack_job(auth("timetable", receipt(&next))).await?;
    }
    assert_eq!(
        api.get_job(auth("timetable", JobId { job_id: id }))
            .await?
            .into_inner()
            .status,
        "DEAD_LETTER"
    );
    assert!(
        api.claim_job(auth("timetable", ()))
            .await?
            .into_inner()
            .job
            .is_none()
    );
    let results: Vec<String> = sqlx::query_scalar(
        "SELECT status::text FROM job_attempts WHERE job_id=$1 ORDER BY attempt_number",
    )
    .bind(id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(results, ["TIMEOUT", "FAILED", "FAILED"]);
    Ok(())
}

/// 같은 예약의 재요청과 취소에서 원래 실행 시각·소유 서비스·권한 경계가 유지되는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("consumers"))]
async fn schedules_preserve_time_and_permissions_across_retries_and_cancellation(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = EventExecution::new(Database::from_pool(pool.clone()));
    assert_eq!(
        api.claim_job(auth("empty", ())).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert_eq!(
        api.schedule_task(auth("empty", schedule(1, "a")))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        api.claim_job(auth("event-admin-fixture", ()))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    let when = OffsetDateTime::now_utc().unix_timestamp() + 3600;
    let (a, b) = tokio::join!(
        api.schedule_task(auth("dorm", schedule(when, "same"))),
        api.schedule_task(auth("dorm", schedule(when, "same")))
    );
    let id = a?.into_inner().job_id;
    assert_eq!(b?.into_inner().job_id, id);
    assert_eq!(
        api.schedule_task(auth("dorm", schedule(when - 1, "same")))
            .await
            .unwrap_err()
            .code(),
        Code::Aborted
    );
    assert!(
        api.claim_job(auth("dorm", ()))
            .await?
            .into_inner()
            .job
            .is_none()
    );
    assert_eq!(
        api.cancel_task(auth("timetable", JobId { job_id: id }))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    api.cancel_task(auth("dorm", JobId { job_id: id })).await?;
    api.cancel_task(auth("dorm", JobId { job_id: id })).await?;
    assert_eq!(
        api.get_job(auth("dorm", JobId { job_id: id }))
            .await?
            .into_inner()
            .status,
        "CANCELLED"
    );
    Ok(())
}

/// 전달 작업 생성이 실패하면 아웃박스가 재시도 가능하고 지원하지 않는 이벤트 버전은 최종 실패가 되는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("consumers"))]
async fn publication_rollback_keeps_outbox_retryable_and_rejects_unknown_schemas(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = EventExecution::new(Database::from_pool(pool.clone()));
    api.set_subscription(subscription(71, true)).await?;
    let id = add_event(&pool, 1).await?;
    sqlx::query(
        "ALTER TABLE jobs ADD CONSTRAINT simulated_write_error CHECK (source_outbox_id IS NULL)",
    )
    .execute(&pool)
    .await?;
    assert!(dispatch::dispatch_one(&pool).await?);
    assert!(!dispatch::dispatch_one(&pool).await?);
    let exhausted = add_event(&pool, 1).await?;
    sqlx::query("UPDATE event_outbox SET max_attempts=1 WHERE id=$1")
        .bind(exhausted)
        .execute(&pool)
        .await?;
    assert!(dispatch::dispatch_one(&pool).await?);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status::text FROM event_outbox WHERE id=$1")
            .bind(exhausted)
            .fetch_one(&pool)
            .await?,
        "DEAD_LETTER"
    );
    let state: String = sqlx::query_scalar("SELECT status::text FROM event_outbox WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(state, "PENDING");
    sqlx::query("UPDATE event_outbox SET available_at=now() WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    sqlx::query("ALTER TABLE jobs DROP CONSTRAINT simulated_write_error")
        .execute(&pool)
        .await?;
    assert!(dispatch::dispatch_one(&pool).await?);
    let bad = add_event(&pool, 2).await?;
    dispatch::dispatch_one(&pool).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status::text FROM event_outbox WHERE id=$1")
            .bind(bad)
            .fetch_one(&pool)
            .await?,
        "DEAD_LETTER"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM jobs")
            .fetch_one(&pool)
            .await?,
        1
    );
    Ok(())
}

#[sqlx::test(migrations = "./migrations", fixtures("consumers"))]
async fn move_delivers_only_approved_endpoints_and_rechecks_on_receipt(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = EventExecution::new(Database::from_pool(pool.clone()));
    for id in [71, 72] {
        api.set_subscription(subscription(id, true)).await?;
    }
    sqlx::query("INSERT INTO service_roster_scopes VALUES(72,6)")
        .execute(&pool)
        .await?;
    let eid = add_event(&pool, 1).await?;
    sqlx::query("UPDATE event_outbox SET payload=jsonb_set(jsonb_set(payload,'{previous_class_id}','5'),'{class_id}','6') WHERE id=$1").bind(eid).execute(&pool).await?;
    dispatch::dispatch_one(&pool).await?;
    sqlx::query("DELETE FROM service_roster_scopes WHERE service_id=72 AND class_id=5")
        .execute(&pool)
        .await?;
    let removed = api
        .claim_job(auth("timetable", ()))
        .await?
        .into_inner()
        .job
        .unwrap();
    let joined = api
        .claim_job(auth("dorm", ()))
        .await?
        .into_inner()
        .job
        .unwrap();
    let old: serde_json::Value = serde_json::from_str(&removed.payload_json)?;
    let new: serde_json::Value = serde_json::from_str(&joined.payload_json)?;
    assert_eq!(
        (
            removed.event_version,
            old["previous_class_id"].as_i64(),
            old["class_id"].as_i64()
        ),
        (2, Some(5), None)
    );
    assert_eq!(
        (
            joined.event_version,
            new["previous_class_id"].as_i64(),
            new["class_id"].as_i64()
        ),
        (1, None, Some(6))
    );
    let recipients:Vec<i64>=sqlx::query_scalar("SELECT actor_service_account_id FROM audit_logs WHERE action='event.class_claimed' ORDER BY actor_service_account_id").fetch_all(&pool).await?;
    assert_eq!(recipients, [71, 72]);
    Ok(())
}

#[sqlx::test(migrations = "./migrations", fixtures("consumers"))]
async fn schedule_limit_keeps_retries_and_fair_delivery(pool: PgPool) -> anyhow::Result<()> {
    let api = EventExecution::new(Database::from_pool(pool.clone()));
    let req = || auth("timetable", schedule(1, "retained"));
    let id = api.schedule_task(req()).await?.into_inner().job_id;
    sqlx::query(
        "INSERT INTO jobs(service_id,job_type,payload,schedule_key,available_at,scheduled_for)
        SELECT 71,'service.task','{}',i::text,now(),now() FROM generate_series(1,255)i",
    )
    .execute(&pool)
    .await?;
    assert_eq!(api.schedule_task(req()).await?.into_inner().job_id, id);
    assert_eq!(
        api.schedule_task(auth("timetable", schedule(1, "fresh")))
            .await
            .unwrap_err()
            .code(),
        Code::ResourceExhausted
    );
    api.set_subscription(subscription(71, true)).await?;
    add_event(&pool, 1).await?;
    dispatch::dispatch_one(&pool).await?;
    assert_eq!(
        api.claim_job(auth("timetable", ()))
            .await?
            .into_inner()
            .job
            .unwrap()
            .event_type,
        CLASS_CHANGED
    );
    assert_eq!(
        api.claim_job(auth("timetable", ()))
            .await?
            .into_inner()
            .job
            .unwrap()
            .event_type,
        TASK
    );
    Ok(())
}

// 선호하는 종류가 다른 트랜잭션에 잠기면 대체 큐를 사용하고, 잠금이 풀리면 다시 우선한다.
#[sqlx::test(migrations = "./migrations", fixtures("consumers"))]
async fn locked_event_falls_back_to_highest_priority_ready_schedule(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = EventExecution::new(Database::from_pool(pool.clone()));
    api.set_subscription(subscription(71, true)).await?;
    add_event(&pool, 1).await?;
    dispatch::dispatch_one(&pool).await?;
    sqlx::query(
        "INSERT INTO jobs(service_id,job_type,payload,schedule_key,priority,available_at)
        VALUES (71,'service.task','{}','normal',1,now()), (71,'service.task','{}','high',9,now()),
               (71,'service.task','{}','future',10,now()+interval '1 day')",
    )
    .execute(&pool)
    .await?;
    let high: i64 =
        sqlx::query_scalar("SELECT id FROM jobs WHERE service_id=71 AND schedule_key='high'")
            .fetch_one(&pool)
            .await?;
    let mut other = pool.begin().await?;
    let event: i64 = sqlx::query_scalar(
        "SELECT id FROM jobs WHERE service_id=71 AND source_outbox_id IS NOT NULL FOR UPDATE",
    )
    .fetch_one(&mut *other)
    .await?;
    let next = api
        .claim_job(auth("timetable", ()))
        .await?
        .into_inner()
        .job
        .unwrap();
    assert_eq!(next.job_id, high);
    other.rollback().await?;
    let next = api
        .claim_job(auth("timetable", ()))
        .await?
        .into_inner()
        .job
        .unwrap();
    assert_eq!(next.job_id, event);
    Ok(())
}

#[sqlx::test(migrations = "./migrations", fixtures("consumers"))]
async fn daily_schedule_limit_counts_recent_completed_jobs_and_allows_replays(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = EventExecution::new(Database::from_pool(pool.clone()));
    sqlx::query(
        "INSERT INTO jobs(service_id,job_type,payload,schedule_key,status,created_at)
        SELECT 71,'service.task','{}',i::text,'COMPLETED',now()-
            CASE WHEN i=0 THEN interval '2 days' ELSE interval '1 hour' END
        FROM generate_series(0,1023)i",
    )
    .execute(&pool)
    .await?;
    let request = || auth("timetable", schedule(1, "last-slot"));
    let id = api.schedule_task(request()).await?.into_inner().job_id;
    assert_eq!(api.schedule_task(request()).await?.into_inner().job_id, id);
    assert_eq!(
        api.schedule_task(auth("timetable", schedule(1, "extra")))
            .await
            .unwrap_err()
            .code(),
        Code::ResourceExhausted
    );
    Ok(())
}

#[sqlx::test(migrations = "./migrations", fixtures("consumers"))]
async fn maintenance_expires_abandoned_preview_without_new_submissions(
    pool: PgPool,
) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO academic_batch_previews(id,actor_id,entries,expires_at) VALUES($1,71,'{}',now()-interval '10 minutes'),($2,71,'{}',now()+interval '10 minutes')").bind(Uuid::new_v4()).bind(Uuid::new_v4()).execute(&pool).await?;
    dispatch::purge_expired(&pool).await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM academic_batch_previews")
            .fetch_one(&pool)
            .await?,
        1
    );
    Ok(())
}
