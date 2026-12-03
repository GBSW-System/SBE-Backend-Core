use super::*;

type WorkRow = (
    i64,
    i64,
    String,
    String,
    String,
    Option<i64>,
    OffsetDateTime,
    OffsetDateTime,
    bool,
    Vec<i64>,
    OffsetDateTime,
);
type AppRow = (i64, i64, i64, i64, String, String, i64, OffsetDateTime);
type HistoryRow = (i64, String, String, OffsetDateTime);

fn workflow(r: WorkRow) -> ApplicationWorkflow {
    let (
        id,
        revision,
        code,
        title,
        description,
        class_id,
        opens,
        closes,
        active,
        reviewer_ids,
        changed,
    ) = r;
    ApplicationWorkflow {
        id,
        revision,
        changed_at_unix_seconds: changed.unix_timestamp(),
        workflow: Some(WorkflowInput {
            code,
            title,
            description,
            class_id,
            opens_at_unix_seconds: opens.unix_timestamp(),
            closes_at_unix_seconds: closes.unix_timestamp(),
            active,
            reviewer_ids,
        }),
    }
}

fn application(r: AppRow) -> Application {
    let (id, workflow_id, applicant_id, workflow_revision, statement, status, revision, changed) =
        r;
    Application {
        id,
        workflow_id,
        applicant_id,
        workflow_revision,
        statement,
        status,
        revision,
        changed_at_unix_seconds: changed.unix_timestamp(),
    }
}

fn workflow_page(rows: Vec<WorkRow>, history: bool) -> WorkflowPage {
    let (rows, next_before_id) = page(rows, |r| if history { r.1 } else { r.0 });
    WorkflowPage {
        items: rows.into_iter().map(workflow).collect(),
        next_before_id,
    }
}

fn application_page(rows: Vec<AppRow>) -> ApplicationPage {
    let (rows, next_before_id) = page(rows, |r| r.0);
    ApplicationPage {
        items: rows.into_iter().map(application).collect(),
        next_before_id,
    }
}

const WORKFLOW_CODE: &str = "abcdefghijklmnopqrstuvwxyz0123456789._-";

fn valid_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 64
        && code.as_bytes()[0].is_ascii_lowercase()
        && code.chars().all(|c| WORKFLOW_CODE.contains(c))
}

/// 신청자에게는 지금 신청 가능한 양식만 보이고 담당자 목록을 내보내지 않는다.
pub(super) async fn list_workflows(
    db: &mut PgConnection,
    user: i64,
    manage: bool,
    q: WorkflowPageQuery,
) -> Result<WorkflowPage, Status> {
    let class = if manage {
        None
    } else {
        class_for_user(db, user).await?
    };
    let rows = sqlx::query_as(
        "SELECT w.id,w.revision,w.code,w.title,w.description,w.class_id,w.opens_at,w.closes_at,w.active,
                CASE WHEN $1 THEN
                  ARRAY(SELECT r.reviewer_id FROM application_workflow_reviewers r WHERE r.workflow_id=w.id ORDER BY r.reviewer_id)
                  ELSE '{}'::bigint[] END, w.changed_at
         FROM application_workflows w
         WHERE ($1 OR (w.active AND w.opens_at<=statement_timestamp() AND w.closes_at>statement_timestamp()
                         AND (w.class_id IS NULL OR w.class_id=$2)))
           AND ($3::bigint IS NULL OR w.id<$3)
         ORDER BY w.id DESC LIMIT 21",
    ).bind(manage).bind(class).bind(before(q.before_id)?).fetch_all(db).await.map_err(db_error)?;
    Ok(workflow_page(rows, false))
}

/// 담당자 권한과 별도로 자신이 배정된 양식만 선택할 수 있다.
pub(super) async fn list_assigned_workflows(
    db: &mut PgConnection,
    user: i64,
    q: WorkflowPageQuery,
) -> Result<WorkflowPage, Status> {
    let rows = sqlx::query_as(
        "SELECT w.id,w.revision,w.code,w.title,w.description,w.class_id,w.opens_at,w.closes_at,w.active,
                '{}'::bigint[], w.changed_at
         FROM application_workflow_reviewers r JOIN application_workflows w ON w.id=r.workflow_id
         WHERE r.reviewer_id=$1 AND ($2::bigint IS NULL OR w.id<$2)
         ORDER BY w.id DESC LIMIT 21",
    ).bind(user).bind(before(q.before_id)?).fetch_all(db).await.map_err(db_error)?;
    Ok(workflow_page(rows, false))
}

/// 양식 변경과 현재 담당자 갱신, 이전 버전 보존을 같은 트랜잭션에서 수행한다.
pub(super) async fn save_workflow(
    db: &mut PgConnection,
    q: WorkflowSave,
) -> Result<ApplicationWorkflow, Status> {
    let input = q.workflow.ok_or_else(invalid)?;
    if !valid_code(&input.code) {
        return Err(invalid());
    }
    let title = text(&input.title, 100, true)?;
    let description = text(&input.description, 2000, false)?;
    let class = input.class_id.map(positive).transpose()?;
    let (opens, closes) = period(input.opens_at_unix_seconds, input.closes_at_unix_seconds)?;
    let mut reviewers = input.reviewer_ids;
    if reviewers.is_empty() || reviewers.len() > 20 || reviewers.iter().any(|&id| id <= 0) {
        return Err(invalid());
    }
    reviewers.sort_unstable();
    if reviewers.windows(2).any(|ids| ids[0] == ids[1]) {
        return Err(invalid());
    }

    let (id, new_revision, changed): (i64, i64, OffsetDateTime) = if let Some(id) = q.id {
        let expected = revision(q.expected_revision)?;
        let (old_code, old_revision): (String, i64) = sqlx::query_as(
            "SELECT code,revision FROM application_workflows WHERE id=$1 FOR UPDATE",
        )
        .bind(positive(id)?)
        .fetch_optional(&mut *db)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
        if old_revision != expected {
            return Err(conflict());
        }
        if old_code != input.code {
            return Err(invalid());
        }
        sqlx::query_as(
            "UPDATE application_workflows
             SET title=$2,description=$3,class_id=$4,opens_at=$5,closes_at=$6,active=$7,revision=revision+1,changed_at=statement_timestamp()
             WHERE id=$1 RETURNING id,revision,changed_at",
        ).bind(id).bind(title).bind(description).bind(class).bind(opens).bind(closes).bind(input.active)
         .fetch_one(&mut *db).await.map_err(db_error)?
    } else {
        if q.expected_revision.is_some() {
            return Err(invalid());
        }
        sqlx::query_as(
            "INSERT INTO application_workflows(code,title,description,class_id,opens_at,closes_at,active)
             VALUES($1,$2,$3,$4,$5,$6,$7) RETURNING id,revision,changed_at",
        ).bind(&input.code).bind(title).bind(description).bind(class).bind(opens).bind(closes).bind(input.active)
         .fetch_one(&mut *db).await.map_err(db_error)?
    };
    let active: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM users WHERE id=ANY($1) AND status='ACTIVE' ORDER BY id FOR SHARE",
    )
    .bind(&reviewers)
    .fetch_all(&mut *db)
    .await
    .map_err(db_error)?;
    if active != reviewers {
        return Err(missing());
    }

    sqlx::query("DELETE FROM application_workflow_reviewers WHERE workflow_id=$1")
        .bind(id)
        .execute(&mut *db)
        .await
        .map_err(db_error)?;
    sqlx::query("INSERT INTO application_workflow_reviewers(workflow_id,reviewer_id) SELECT $1,unnest($2::bigint[])")
        .bind(id).bind(&reviewers).execute(&mut *db).await.map_err(db_error)?;
    sqlx::query(
        "INSERT INTO application_workflow_revisions(
             workflow_id,revision,code,title,description,class_id,opens_at,closes_at,active,reviewer_ids,changed_at)
         SELECT id,revision,code,title,description,class_id,opens_at,closes_at,active,$2,changed_at FROM application_workflows WHERE id=$1",
    ).bind(id).bind(&reviewers).execute(db).await.map_err(db_error)?;
    Ok(workflow((
        id,
        new_revision,
        input.code,
        title.into(),
        description.into(),
        class,
        opens,
        closes,
        input.active,
        reviewers,
        changed,
    )))
}

pub(super) async fn workflow_history(
    db: &mut PgConnection,
    q: WorkflowHistoryQuery,
) -> Result<WorkflowPage, Status> {
    let id = positive(q.id)?;
    sqlx::query_scalar::<_, i64>("SELECT id FROM application_workflows WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *db)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    let rows=sqlx::query_as(
        "SELECT workflow_id,revision,code,title,description,class_id,opens_at,closes_at,active,reviewer_ids,changed_at
         FROM application_workflow_revisions WHERE workflow_id=$1 AND ($2::bigint IS NULL OR revision<$2)
         ORDER BY revision DESC LIMIT 21",
    ).bind(id).bind(before(q.before)?).fetch_all(db).await.map_err(db_error)?;
    Ok(workflow_page(rows, true))
}

pub(super) async fn submit(
    db: &mut PgConnection,
    user: i64,
    q: ApplicationSubmit,
) -> Result<Application, Status> {
    let workflow_id = positive(q.workflow_id)?;
    let statement = text(&q.statement, 2000, true)?;
    // 양식 교체와 접수가 겹쳐도 접수에 사용한 양식 리비전을 정확히 유지한다.
    let (workflow_revision,class,open): (i64,Option<i64>,bool) = sqlx::query_as(
        "SELECT revision,class_id,active AND opens_at<=statement_timestamp() AND closes_at>statement_timestamp()
         FROM application_workflows WHERE id=$1 FOR SHARE",
    ).bind(workflow_id).fetch_optional(&mut *db).await.map_err(db_error)?.ok_or_else(missing)?;
    if let Some(class_id) = class {
        if class_for_user(db, user).await? != Some(class_id) {
            return Err(missing());
        }
    }
    if !open {
        return Err(Status::failed_precondition("신청 접수 기간이 아닙니다."));
    }
    let row:AppRow=sqlx::query_as(
        "INSERT INTO applications(workflow_id,applicant_id,workflow_revision,statement) VALUES($1,$2,$3,$4)
         RETURNING id,workflow_id,applicant_id,workflow_revision,statement,status,revision,changed_at",
    ).bind(workflow_id).bind(user).bind(workflow_revision).bind(statement).fetch_one(&mut *db).await.map_err(db_error)?;
    append_history(db, row.0, "").await?;
    Ok(application(row))
}

pub(super) async fn list_own(
    db: &mut PgConnection,
    user: i64,
    q: WorkflowPageQuery,
) -> Result<ApplicationPage, Status> {
    let rows=sqlx::query_as(
        "SELECT id,workflow_id,applicant_id,workflow_revision,statement,status,revision,changed_at FROM applications
         WHERE applicant_id=$1 AND ($2::bigint IS NULL OR id<$2) ORDER BY id DESC LIMIT 21",
    ).bind(user).bind(before(q.before_id)?).fetch_all(db).await.map_err(db_error)?;
    Ok(application_page(rows))
}

pub(super) async fn get_own(
    db: &mut PgConnection,
    user: i64,
    id: i64,
) -> Result<Application, Status> {
    let row = sqlx::query_as(
        "SELECT id,workflow_id,applicant_id,workflow_revision,statement,status,revision,changed_at
         FROM applications WHERE id=$1 AND applicant_id=$2",
    )
    .bind(positive(id)?)
    .bind(user)
    .fetch_optional(db)
    .await
    .map_err(db_error)?
    .ok_or_else(missing)?;
    Ok(application(row))
}

/// 양식 행을 먼저 읽기 잠그고 이후 새 스냅샷에서 현재 담당자 배정을 확인한다.
async fn assigned(db: &mut PgConnection, user: i64, workflow_id: i64) -> Result<(), Status> {
    sqlx::query_scalar::<_, i64>("SELECT id FROM application_workflows WHERE id=$1 FOR SHARE")
        .bind(positive(workflow_id)?)
        .fetch_optional(&mut *db)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    sqlx::query_scalar::<_,i64>("SELECT reviewer_id FROM application_workflow_reviewers WHERE workflow_id=$1 AND reviewer_id=$2")
        .bind(workflow_id).bind(user).fetch_optional(db).await.map_err(db_error)?.ok_or_else(missing)?;
    Ok(())
}

pub(super) async fn list_review(
    db: &mut PgConnection,
    user: i64,
    q: WorkflowHistoryQuery,
) -> Result<ApplicationPage, Status> {
    assigned(db, user, q.id).await?;
    let rows=sqlx::query_as(
        "SELECT id,workflow_id,applicant_id,workflow_revision,statement,status,revision,changed_at FROM applications
         WHERE workflow_id=$1 AND applicant_id<>$2 AND ($3::bigint IS NULL OR id<$3) ORDER BY id DESC LIMIT 21",
    ).bind(q.id).bind(user).bind(before(q.before)?).fetch_all(db).await.map_err(db_error)?;
    Ok(application_page(rows))
}

async fn application_for_review(db: &mut PgConnection, user: i64, id: i64) -> Result<(), Status> {
    let workflow_id=sqlx::query_scalar(
        "SELECT a.workflow_id FROM applications a JOIN application_workflow_reviewers r ON r.workflow_id=a.workflow_id
         WHERE a.id=$1 AND a.applicant_id<>$2 AND r.reviewer_id=$2",
    ).bind(positive(id)?).bind(user).fetch_optional(&mut *db).await.map_err(db_error)?.ok_or_else(missing)?;
    assigned(db, user, workflow_id).await
}

pub(super) async fn history(
    db: &mut PgConnection,
    user: i64,
    review: bool,
    q: WorkflowHistoryQuery,
) -> Result<ApplicationHistoryPage, Status> {
    if review {
        application_for_review(db, user, q.id).await?;
    } else {
        sqlx::query_scalar::<_, i64>("SELECT id FROM applications WHERE id=$1 AND applicant_id=$2")
            .bind(positive(q.id)?)
            .bind(user)
            .fetch_optional(&mut *db)
            .await
            .map_err(db_error)?
            .ok_or_else(missing)?;
    }
    let rows:Vec<HistoryRow>=sqlx::query_as(
        "SELECT revision,status,reason,changed_at FROM application_revisions
         WHERE application_id=$1 AND ($2::bigint IS NULL OR revision<$2) ORDER BY revision DESC LIMIT 21",
    ).bind(q.id).bind(before(q.before)?).fetch_all(db).await.map_err(db_error)?;
    let (rows, next_before_revision) = page(rows, |r| r.0);
    Ok(ApplicationHistoryPage {
        items: rows
            .into_iter()
            .map(
                |(revision, status, reason, changed)| ApplicationHistoryEntry {
                    revision,
                    status,
                    reason,
                    changed_at_unix_seconds: changed.unix_timestamp(),
                },
            )
            .collect(),
        next_before_revision,
    })
}

async fn append_history(db: &mut PgConnection, id: i64, reason: &str) -> Result<(), Status> {
    sqlx::query(
        "INSERT INTO application_revisions(application_id,revision,status,reason,changed_at)
         SELECT id,revision,status,$2,changed_at FROM applications WHERE id=$1",
    )
    .bind(id)
    .bind(reason)
    .execute(db)
    .await
    .map_err(db_error)?;
    Ok(())
}

pub(super) async fn decide(
    db: &mut PgConnection,
    user: i64,
    review: bool,
    q: ApplicationDecision,
) -> Result<Application, Status> {
    let id = positive(q.id)?;
    let desired = revision(q.expected_revision)?;
    let (decision, reason) = if review {
        if !matches!(q.decision.as_str(), "APPROVED" | "REJECTED") {
            return Err(invalid());
        }
        (
            q.decision.as_str(),
            text(&q.reason, 1000, q.decision == "REJECTED")?,
        )
    } else {
        if !q.decision.is_empty() || !q.reason.is_empty() {
            return Err(invalid());
        }
        ("CANCELLED", "")
    };
    if review {
        application_for_review(db, user, id).await?;
    }
    let (old,status): (i64,String)=sqlx::query_as(
        "SELECT revision,status FROM applications WHERE id=$1 AND ($3 OR applicant_id=$2) FOR UPDATE",
    ).bind(id).bind(user).bind(review).fetch_optional(&mut *db).await.map_err(db_error)?.ok_or_else(missing)?;
    if old != desired || status != "PENDING" {
        return Err(conflict());
    }
    let row=sqlx::query_as(
        "UPDATE applications SET status=$2,revision=revision+1,changed_at=statement_timestamp() WHERE id=$1
         RETURNING id,workflow_id,applicant_id,workflow_revision,statement,status,revision,changed_at",
    ).bind(id).bind(decision).fetch_one(&mut *db).await.map_err(db_error)?;
    append_history(db, id, reason).await?;
    Ok(application(row))
}
