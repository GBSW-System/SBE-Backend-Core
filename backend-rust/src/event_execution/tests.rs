use super::*;
use sqlx::PgPool;
use tonic::Code;

fn auth<T>(token: &str, input: T) -> Request<T> {
    let mut r = Request::new(input);
    r.metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    r
}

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

async fn add_event(pool: &PgPool, version: i32) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar("INSERT INTO event_outbox (event_id,event_type,event_version,aggregate_type,aggregate_id,payload)
        VALUES ($1,$2,$3,'enrollment','55',$4) RETURNING id")
        .bind(Uuid::new_v4().to_string()).bind(CLASS_CHANGED).bind(version)
        .bind(serde_json::json!({"student_id":3,"academic_year":2026,"previous_class_id":null,"class_id":5,"revision":8,"private_note":"must be excluded"}))
        .fetch_one(pool).await?)
}

fn receipt(job: &JobDelivery) -> JobReceipt {
    JobReceipt {
        job_id: job.job_id,
        lease_token: job.lease_token.clone(),
    }
}

fn schedule(when: i64, key: &str) -> ScheduleTaskRequest {
    ScheduleTaskRequest {
        task_key: "calendar.sync".into(),
        idempotency_key: key.into(),
        run_at_unix_seconds: Some(when),
    }
}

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
    let when = Utc::now().timestamp() + 3600;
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
