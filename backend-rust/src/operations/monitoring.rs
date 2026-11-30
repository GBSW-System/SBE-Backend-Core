use super::*;

pub(super) async fn event_types(_: &mut Access<'_>, _: ()) -> Result<EventTypesResponse, Status> {
    Ok(EventTypesResponse {
        events: vec![EventType {
            r#type: crate::event_execution::CLASS_CHANGED.into(),
            version: 1,
        }],
    })
}

pub(super) async fn subscriptions(
    a: &mut Access<'_>,
    service_id: i64,
) -> Result<SubscriptionsResponse, Status> {
    service(&mut a.tx, service_id).await?;
    let event_types = sqlx::query_scalar(
        "SELECT event_type FROM event_subscriptions WHERE service_id=$1 ORDER BY event_type",
    )
    .bind(service_id)
    .fetch_all(&mut *a.tx)
    .await
    .map_err(db_error)?;
    Ok(SubscriptionsResponse { event_types })
}

fn safe_error(code: Option<String>) -> Option<String> {
    code.map(|s| {
        if matches!(s.as_str(), "LEASE_EXPIRED" | "WORKER_RETRY") {
            s
        } else {
            "OTHER".into()
        }
    })
}

pub(super) async fn list_jobs(a: &mut Access<'_>, q: JobQuery) -> Result<JobPage, Status> {
    let owner = a.service.or(q.service_id).ok_or_else(invalid)?;
    service(&mut a.tx, owner).await?;
    if let Some(s) = &q.status
        && !matches!(
            s.as_str(),
            "PENDING" | "RUNNING" | "COMPLETED" | "FAILED" | "CANCELLED" | "DEAD_LETTER"
        )
    {
        return Err(invalid());
    }
    let rows=sqlx::query("SELECT id,job_type,status::text,attempts,max_attempts,floor(extract(epoch from available_at))::bigint,last_error FROM jobs
       WHERE service_id=$1 AND (source_outbox_id IS NOT NULL OR schedule_key IS NOT NULL) AND ($2::text IS NULL OR status::text=$2)
       AND ($3::bigint IS NULL OR id<$3) ORDER BY id DESC LIMIT 21").bind(owner).bind(q.status).bind(before(q.before_id)?)
       .map(|r:sqlx::postgres::PgRow|Job{id:r.get(0),r#type:r.get(1),status:r.get(2),attempts:r.get(3),max_attempts:r.get(4),available_at:r.get(5),error_code:safe_error(r.get(6))})
       .fetch_all(&mut *a.tx).await.map_err(db_error)?;
    let (jobs, next_before_id) = page(rows, |x| x.id);
    Ok(JobPage {
        jobs,
        next_before_id,
    })
}

pub(super) async fn list_attempts(
    a: &mut Access<'_>,
    q: AttemptQuery,
) -> Result<AttemptPage, Status> {
    let owner = a.service.or(q.service_id).ok_or_else(invalid)?;
    sqlx::query("SELECT id FROM jobs WHERE id=$1 AND service_id=$2 AND (source_outbox_id IS NOT NULL OR schedule_key IS NOT NULL)")
       .bind(positive(q.job_id)?).bind(positive(owner)?).fetch_optional(&mut *a.tx).await.map_err(db_error)?.ok_or_else(missing)?;
    let rows=sqlx::query("SELECT id,attempt_number,status::text,floor(extract(epoch from started_at))::bigint,floor(extract(epoch from finished_at))::bigint,error_code
       FROM job_attempts WHERE job_id=$1 AND ($2::bigint IS NULL OR id<$2) ORDER BY id DESC LIMIT 21")
       .bind(q.job_id).bind(before(q.before_id)?).map(|r:sqlx::postgres::PgRow|Attempt{id:r.get(0),number:r.get(1),status:r.get(2),started_at:r.get(3),finished_at:r.get(4),error_code:safe_error(r.get(5))})
       .fetch_all(&mut *a.tx).await.map_err(db_error)?;
    let (attempts, next_before_id) = page(rows, |x| x.id);
    Ok(AttemptPage {
        attempts,
        next_before_id,
    })
}

pub(super) async fn redrive_job(a: &mut Access<'_>, q: RedriveRequest) -> Result<Revision, Status> {
    let attempts = expected(q.expected_attempts)?;
    let (status, _) = lock_service(&mut a.tx, q.service_id).await?;
    let row:(String,i64,Option<i64>,Option<i64>)=sqlx::query_as("SELECT status::text,attempts,last_redrive_attempt,source_outbox_id FROM jobs
       WHERE id=$1 AND service_id=$2 AND (source_outbox_id IS NOT NULL OR schedule_key IS NOT NULL) FOR UPDATE")
       .bind(positive(q.job_id)?).bind(q.service_id).fetch_optional(&mut *a.tx).await.map_err(db_error)?.ok_or_else(missing)?;
    if row.2 == Some(attempts) {
        return Ok(Revision {
            id: q.job_id,
            revision: attempts,
        });
    }
    if row.1 != attempts {
        return Err(conflict());
    }
    if status != "ACTIVE" || row.0 != "DEAD_LETTER" || attempts >= 4294967295 {
        return Err(Status::failed_precondition(
            "활성 서비스의 최종 실패 작업만 재시도할 수 있습니다.",
        ));
    }
    if let Some(outbox) = row.3 {
        let eligible:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM event_outbox e JOIN event_subscriptions s ON s.event_type=e.event_type
             WHERE e.id=$1 AND s.service_id=$2 AND s.subscribed_at<=e.created_at AND NOT EXISTS(
             SELECT FROM processed_events p WHERE p.consumer_code='service:' || s.service_id::text AND p.event_id=e.event_id))")
            .bind(outbox).bind(q.service_id).fetch_one(&mut *a.tx).await.map_err(db_error)?;
        if !eligible {
            return Err(Status::failed_precondition(
                "이미 처리했거나 구독이 변경된 이벤트입니다.",
            ));
        }
    }
    sqlx::query("UPDATE jobs SET status='PENDING',worker_id=NULL,lease_until=NULL,last_error=NULL,
       started_at=NULL,completed_at=NULL,available_at=clock_timestamp(),last_redrive_attempt=attempts,
       max_attempts=LEAST(4294967295,attempts+3) WHERE id=$1")
       .bind(q.job_id).execute(&mut *a.tx).await.map_err(db_error)?;
    a.audit(
        q.service_id,
        "job.redriven",
        json!({"jobId":q.job_id,"attempts":attempts}),
    )
    .await?;
    Ok(Revision {
        id: q.job_id,
        revision: attempts,
    })
}

pub(super) async fn search_audit(a: &mut Access<'_>, q: AuditQuery) -> Result<AuditPage, Status> {
    let from = q.from_time.map(unix).transpose()?;
    let until = q.until_time.map(unix).transpose()?;
    if matches!((from,until),(Some(l),Some(r)) if l>=r) {
        return Err(invalid());
    }
    let req_id = q
        .request_id
        .as_deref()
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|_| invalid())?
        .map(|u| u.to_string());
    let rows=sqlx::query("SELECT id,actor_type::text,actor_user_id,service_id,action,result::text,resource_type,resource_id,request_id::text,floor(extract(epoch from created_at))::bigint FROM audit_logs
       WHERE ($1::bigint IS NULL OR id<$1) AND ($2::bigint IS NULL OR actor_user_id=$2)
       AND ($3::bigint IS NULL OR (resource_type IN ('user','private_profile') AND resource_id=$3::text))
       AND ($4::bigint IS NULL OR service_id=$4) AND ($5::text IS NULL OR request_id=$5)
       AND ($6::timestamptz IS NULL OR created_at>=$6) AND ($7::timestamptz IS NULL OR created_at<$7)
       AND (CASE WHEN $8 THEN event_type='ACCESS' AND resource_type='private_profile' ELSE resource_type IS DISTINCT FROM 'private_profile' END)
       ORDER BY id DESC LIMIT 21")
       .bind(before(q.before_id)?).bind(before(q.actor_user_id)?).bind(before(q.target_user_id)?).bind(before(q.service_id)?)
       .bind(req_id).bind(from).bind(until).bind(q.privacy)
       .map(|r:sqlx::postgres::PgRow|AuditRecord{id:r.get(0),actor_type:r.get(1),actor_user_id:r.get(2),service_id:r.get(3),action:r.get(4),result:r.get(5),resource_type:r.get(6),resource_id:r.get(7),request_id:r.get(8),occurred_at:r.get(9)})
       .fetch_all(&mut *a.tx).await.map_err(db_error)?;
    let (entries, next_before_id) = page(rows, |x| x.id);
    Ok(AuditPage {
        entries,
        next_before_id,
    })
}

pub(super) async fn metrics(a: &mut Access<'_>, pool: &sqlx::PgPool) -> Result<Metrics, Status> {
    let (waiting_jobs,running_jobs,dead_letter_jobs,oldest_ready_job_age_seconds,waiting_events,dead_letter_events)=sqlx::query_as(
        "SELECT count(*) FILTER(WHERE status='PENDING'),count(*) FILTER(WHERE status='RUNNING'),count(*) FILTER(WHERE status='DEAD_LETTER'),
        COALESCE(floor(extract(epoch from now()-min(available_at) FILTER(WHERE status='PENDING' AND available_at<=now())))::bigint,0),
        (SELECT count(*) FROM event_outbox WHERE status IN ('PENDING','FAILED')), (SELECT count(*) FROM event_outbox WHERE status='DEAD_LETTER') FROM jobs")
        .fetch_one(&mut *a.tx).await.map_err(db_error)?;
    Ok(Metrics {
        waiting_jobs,
        running_jobs,
        dead_letter_jobs,
        oldest_ready_job_age_seconds,
        waiting_events,
        dead_letter_events,
        pool_size: i64::from(pool.size()),
        idle_connections: pool.num_idle() as i64,
    })
}
