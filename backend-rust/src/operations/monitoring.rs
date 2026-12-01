//! 서비스별 작업·재시도 이력을 조회하고 실패 작업 재처리, 감사 검색과 운영 지표 집계를 수행한다.

use super::*;

/// 현재 전달을 지원하는 학급 변경 이벤트의 이름과 스키마 버전을 반환한다.
pub(super) async fn event_types(_: &mut Access<'_>, _: ()) -> Result<EventTypesResponse, Status> {
    Ok(EventTypesResponse {
        events: vec![EventType {
            r#type: crate::event_execution::CLASS_CHANGED.into(),
            version: 1,
        }],
    })
}

/// 서비스 존재를 검사하고 그 서비스가 구독한 이벤트 유형을 이름순으로 반환한다.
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

/// 공개할 리스 만료·작업자 재시도 코드만 보존하고 나머지 세부 오류는 OTHER로 묶는다.
fn safe_error(code: Option<String>) -> Option<String> {
    code.map(|s| {
        if matches!(s.as_str(), "LEASE_EXPIRED" | "WORKER_RETRY") {
            s
        } else {
            "OTHER".into()
        }
    })
}

/// 소유 서비스와 선택적 상태·ID 커서로 예약 및 이벤트 전달 작업을 걸러 최신순으로 반환한다.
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

/// 작업이 지정한 서비스의 소유인지 확인한 다음 시도별 시작·종료 시각과 정제한 오류 코드를 조회한다.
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

/// 활성 서비스의 최종 실패 작업을 다시 예약한다. 같은 시도 번호에 대한 재처리 요청은 한 번만 반영한다.
pub(super) async fn redrive_job(a: &mut Access<'_>, q: RedriveRequest) -> Result<Revision, Status> {
    let attempts = expected(q.expected_attempts)?;
    let (status, _) = lock_service(&mut a.tx, q.service_id).await?;
    let row:(String,i64,Option<i64>,Option<i64>)=sqlx::query_as("SELECT status::text,attempts,last_redrive_attempt,source_outbox_id FROM jobs
       WHERE id=$1 AND service_id=$2 AND (source_outbox_id IS NOT NULL OR schedule_key IS NOT NULL) FOR UPDATE")
       .bind(positive(q.job_id)?).bind(q.service_id).fetch_optional(&mut *a.tx).await.map_err(db_error)?.ok_or_else(missing)?;
    // 이미 같은 실패 횟수에서 재처리했다면 재예약이나 감사 행을 중복 생성하지 않는다.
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

/// 요청한 필터와 페이지 경계를 적용해 개인정보 접근 또는 일반 감사 기록을 반환한다.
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
    let rows=sqlx::query("WITH visible AS (
        SELECT id, actor_type, CASE WHEN action='auth.login' AND result<>'SUCCESS' THEN NULL ELSE actor_user_id END AS actor_user_id,
            service_id,action,result,resource_type,
            CASE WHEN action='auth.login' AND result<>'SUCCESS' OR
                  NOT $8 AND (action IN ('academic.profile_read','academic.history_read','academic.placement_read','academic.roster_read',
                       'club.history_read','club.members_read','club.applications_read','event.class_claimed','roster.snapshot_reused',
                       'roster.delegated_read','roster.snapshot_created','roster.snapshot_read','roster.changes_read')
                       OR action IN ('delegation.used','delegation.issued') AND resource_type IN ('roster.delegated','timetable.self'))
                 THEN NULL ELSE resource_id END AS resource_id,
            request_id,created_at,actor_service_account_id,data
        FROM audit_logs WHERE CASE WHEN $8 THEN
              (resource_type='private_profile' AND (event_type='ACCESS' OR action='private_profile.updated'))
              OR action IN ('academic.profile_read','academic.history_read','academic.placement_read','academic.roster_read',
                       'club.history_read','club.members_read','club.applications_read','event.class_claimed','roster.snapshot_reused',
                       'roster.delegated_read','roster.snapshot_created','roster.snapshot_read','roster.changes_read')
              OR (resource_type IN ('timetable.self','roster.delegated') AND action IN ('delegation.used','delegation.issued'))
            ELSE resource_type IS DISTINCT FROM 'private_profile' END)
       SELECT id,actor_type::text,actor_user_id,service_id,action,result::text,resource_type,resource_id,
          request_id::text,floor(extract(epoch from created_at))::bigint,actor_service_account_id,
          CASE WHEN action IN ('service.account_issued','service.account_rotated','service.account_revoked','service.account_scopes_changed') THEN (data->>'accountId')::bigint END,
          CASE WHEN action IN ('role.permission_added','role.permission_removed') THEN (data->>'permissionId')::bigint END,
          CASE WHEN action='account.status_changed' THEN data->>'previousStatus' END,
          CASE WHEN action='account.status_changed' THEN data->>'newStatus' END,
          CASE WHEN action='account.status_changed' THEN (data->>'revision')::bigint END
       FROM visible WHERE ($1::bigint IS NULL OR id<$1) AND ($2::bigint IS NULL OR actor_user_id=$2)
       AND ($3::bigint IS NULL OR ((resource_type IN ('user','private_profile') OR $8 AND resource_type='academic_user') AND resource_id=$3::text))
       AND ($4::bigint IS NULL OR service_id=$4) AND ($5::text IS NULL OR request_id=$5)
       AND ($6::timestamptz IS NULL OR created_at>=$6) AND ($7::timestamptz IS NULL OR created_at<$7)
       ORDER BY id DESC LIMIT 21")
       .bind(before(q.before_id)?).bind(before(q.actor_user_id)?).bind(before(q.target_user_id)?).bind(before(q.service_id)?)
       .bind(req_id).bind(from).bind(until).bind(q.privacy)
       .map(|r:sqlx::postgres::PgRow|AuditRecord{id:r.get(0),actor_type:r.get(1),actor_user_id:r.get(2),service_id:r.get(3),action:r.get(4),result:r.get(5),resource_type:r.get(6),resource_id:r.get(7),request_id:r.get(8),occurred_at:r.get(9),actor_service_account_id:r.get(10), target_service_account_id:r.get(11), permission_id:r.get(12), previous_status:r.get(13), new_status:r.get(14), revision:r.get(15)})
       .fetch_all(&mut *a.tx).await.map_err(db_error)?;
    let (entries, next_before_id) = page(rows, |x| x.id);
    Ok(AuditPage {
        entries,
        next_before_id,
    })
}

/// 저장된 작업·이벤트의 상태별 수치와 현재 풀의 연결 사용 현황을 운영 응답으로 묶는다.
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
