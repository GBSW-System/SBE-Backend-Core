//! 문제와 제출을 버전으로 저장하고 외부 채점 담당자가 큐를 조회해 결과를 기록할 수 있게 한다.

use super::*;
/// 문제 게시·조회, 내 제출, 채점 대기 목록과 판정 결과 저장을 OJ 서비스 경로 아래에 연결한다.
pub(super) fn routes() -> Router<App> {
    Router::new().nest(
        "/api/oj",
        Router::new()
            .route("/problems/{code}", put(publish).get(problem))
            .route("/submissions", post(submit).get(mine))
            .route("/submissions/{id}", get(detail))
            .route("/admin/submissions", get(queue))
            .route("/admin/submissions/{id}/result", put(result)),
    )
}
/// 문제를 새로 게시하거나 갱신할 때 사용할 제목·활성 상태와 기대 리비전이다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Problem {
    expected_revision: i64,
    title: String,
    active: bool,
}
/// 채점 관리 권한과 기대 리비전을 검사하고 문제 코드에 새 버전을 추가한다.
async fn publish(
    State(app): State<App>,
    h: HeaderMap,
    Path(code): Path<String>,
    Json(r): Json<Problem>,
) -> Reply {
    let actor = app.actor(&h, "oj.manage").await?;
    if !clean(&code, 64) || !clean(&r.title, 160) || r.expected_revision < 0 {
        return Err(invalid());
    }
    let revision:i64=sqlx::query_scalar("INSERT INTO oj_problems(code,revision,title,active,actor_id) SELECT $1,$2::bigint+1,$3,$4,$5
        WHERE COALESCE((SELECT MAX(revision) FROM oj_problems WHERE code=$1),0)=$2 ON CONFLICT DO NOTHING RETURNING revision")
        .bind(code).bind(r.expected_revision).bind(r.title).bind(r.active).bind(actor.user_id).fetch_optional(&app.db).await?.ok_or_else(conflict)?;
    Ok(Json(json!({"revision":revision})))
}
/// 사용자 위임을 확인한 뒤, 해당 문제 코드의 최신 버전이 활성 상태일 때만 제목과 리비전을 공개한다.
async fn problem(State(app): State<App>, h: HeaderMap, Path(code): Path<String>) -> Reply {
    app.actor(&h, "oj.self").await?;
    let value = sqlx::query_scalar(
        "SELECT jsonb_build_object('code',code,'title',title,'revision',revision) FROM
        (SELECT * FROM oj_problems WHERE code=$1 ORDER BY revision DESC LIMIT 1) p WHERE active",
    )
    .bind(code)
    .fetch_optional(&app.db)
    .await?
    .ok_or_else(missing)?;
    Ok(Json(value))
}
/// 문제 코드, 언어와 소스 코드를 담은 제출 본문이다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Submission {
    problem_code: String,
    language: String,
    source_code: String,
}
/// 사용자와 멱등 키 단위로 요청을 직렬화한다. 유효한 문제 버전에 제출과 채점 대기 행을 저장하고 동일한 재전송에는 기존 ID를 반환한다.
async fn submit(State(app): State<App>, h: HeaderMap, Json(r): Json<Submission>) -> Reply {
    let user = app.actor(&h, "oj.self").await?.user_id;
    let key = request_key(&h)?;
    if !clean(&r.problem_code, 64)
        || !matches!(
            r.language.as_str(),
            "rust" | "java" | "python" | "cpp" | "c"
        )
        || r.source_code.trim().is_empty()
        || r.source_code.len() > 65536
        || r.source_code.contains('\0')
    {
        return Err(invalid());
    }
    let mut tx = app.db.begin().await?;
    // 같은 사용자·멱등 키의 제출 요청은 기존 제출을 검사하기 전에 한 트랜잭션씩 진행한다.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text||':'||$2::uuid::text,0))")
        .bind(user.to_string())
        .bind(key)
        .execute(&mut *tx)
        .await?;
    let existing:Option<(i64,bool)>=sqlx::query_as("SELECT id,(problem_code=$3 AND language=$4 AND source_code=$5) FROM oj_submissions WHERE user_id=$1 AND request_id=$2")
        .bind(user).bind(key).bind(&r.problem_code).bind(&r.language).bind(&r.source_code).fetch_optional(&mut *tx).await?;
    let id = match existing {
        Some((id, true)) => id,
        Some((_, false)) => return Err(conflict()),
        None => {
            // 신규 접수만 예산을 사용한다. 같은 키의 재전송은 한도에 도달해도 성공한다.
            sqlx::query("SELECT pg_advisory_xact_lock(736219,1)")
                .execute(&mut *tx)
                .await?;
            let (mine, all): (i64,i64) = sqlx::query_as(
                "SELECT count(*) FILTER (WHERE s.user_id=$1), count(*) FROM oj_submissions s
                 WHERE NOT EXISTS (SELECT FROM oj_results r WHERE r.submission_id=s.id AND r.revision>1)")
                .bind(user).fetch_one(&mut *tx).await?;
            let (n, bytes): (i64,i64) = sqlx::query_as(
                "SELECT count(*),coalesce(sum(octet_length(source_code)) FILTER
                 (WHERE created_at>=now()-interval '7 days'),0)::bigint FROM oj_submissions WHERE user_id=$1")
                .bind(user).fetch_one(&mut *tx).await?;
            if mine >= 32
                || all >= 512
                || n >= 4096
                || bytes + r.source_code.len() as i64 > 4 * 1024 * 1024
            {
                return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "SUBMISSION_LIMIT"));
            }
            let id:i64=sqlx::query_scalar("INSERT INTO oj_submissions(user_id,request_id,problem_code,problem_revision,language,source_code)
                SELECT $1,$2,p.code,p.revision,$4,$5 FROM (SELECT * FROM oj_problems WHERE code=$3 ORDER BY revision DESC LIMIT 1) p WHERE active RETURNING id")
                .bind(user).bind(key).bind(r.problem_code).bind(r.language).bind(r.source_code).fetch_optional(&mut *tx).await?.ok_or_else(missing)?;
            sqlx::query("INSERT INTO oj_results(submission_id,revision,verdict,actor_id) VALUES($1,1,'QUEUED',$2)").bind(id).bind(user).execute(&mut *tx).await?;
            id
        }
    };
    tx.commit().await?;
    Ok(Json(json!({"id":id,"revision":1})))
}
/// 본인 제출과 최신 결과를 ID 순서로 읽는다. 목록과 상세 조회에는 소스가 필요하지 않다.
async fn records(
    app: &App,
    h: &HeaderMap,
    after: i64,
    id: Option<i64>,
) -> Result<Vec<Value>, ApiError> {
    let actor = app.actor(h, "oj.self").await?;
    Ok(sqlx::query_scalar("SELECT jsonb_build_object('id',s.id,'problemCode',s.problem_code,'problemRevision',s.problem_revision,'language',s.language,
        'verdict',r.verdict,'score',r.score,'revision',r.revision)
        FROM oj_submissions s CROSS JOIN LATERAL (SELECT * FROM oj_results WHERE submission_id=s.id ORDER BY revision DESC LIMIT 1) r
        WHERE s.user_id=$1 AND ($2::bigint IS NULL OR s.id=$2) AND s.id>$3 ORDER BY s.id LIMIT 51")
        .bind(actor.user_id).bind(id).bind(after).fetch_all(&app.db).await?)
}
/// 본인의 제출과 최신 판정 요약을 커서 이후부터 조회한다.
async fn mine(State(a): State<App>, h: HeaderMap, Query(p): Query<Page>) -> Reply {
    Ok(listing(records(&a, &h, cursor(&p)?, None).await?))
}
/// 채점 대기는 학생마다 한 차례에 한 건씩 배치한다. 같은 차례에서는 먼저 들어온 답안을 먼저 제공한다.
async fn queue(State(a): State<App>, h: HeaderMap, Query(p): Query<Page>) -> Reply {
    let actor = a.actor(&h, "oj.manage").await?;
    let after = cursor(&p)?;
    let mut tx = a.db.begin().await?;
    // 읽기와 턴 배정을 직렬화해 새 답안이 이미 반환한 페이지 앞으로 들어가는 일을 막는다.
    let legacy_max: i64 = sqlx::query_scalar(
        "SELECT legacy_max_id FROM oj_queue_progress WHERE singleton FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    let (turn, anchor, legacy_after): (i64, i64, i64) = if after <= legacy_max {
        // 전환 전의 커서는 해당 ID까지 이미 본 것으로 취급한다. 이후 페이지에도 이 조건을 보존한다.
        (0, 0, after)
    } else {
        sqlx::query_as("SELECT s.judge_round,s.id,c.legacy_after_id FROM oj_judge_cursors c JOIN oj_submissions s ON s.id=c.submission_id WHERE c.token=$1")
            .bind(after).fetch_optional(&mut *tx).await?.ok_or_else(invalid)?
    };
    let mut rows:Vec<(i64,i64,Value)>=sqlx::query_as("SELECT s.judge_round,s.id,
        jsonb_build_object('id',s.id,'problemCode',s.problem_code,'problemRevision',s.problem_revision,'language',s.language,
        'verdict',r.verdict,'score',r.score,'revision',r.revision,'sourceCode',s.source_code)
        FROM oj_submissions s JOIN oj_results r ON r.submission_id=s.id AND r.revision=1
        WHERE s.id>$1 AND (s.judge_round,s.id)>($2,$3) AND r.verdict='QUEUED'
          AND NOT EXISTS(SELECT FROM oj_results done WHERE done.submission_id=s.id AND done.revision>1)
        ORDER BY s.judge_round,s.id LIMIT 51").bind(legacy_after).bind(turn).bind(anchor).fetch_all(&mut *tx).await?;
    let more = rows.len() > 50;
    rows.truncate(50);
    let next: Option<i64> = if let Some((round, id, _)) = rows.last() {
        sqlx::query("UPDATE oj_queue_progress SET last_shown_round=greatest(last_shown_round,$1) WHERE singleton")
            .bind(round).execute(&mut *tx).await?;
        // 동일한 페이지 재시도에 같은 숫자를 반환한다.
        let existing = sqlx::query_scalar(
            "SELECT token FROM oj_judge_cursors WHERE submission_id=$1 AND legacy_after_id=$2",
        )
        .bind(id)
        .bind(legacy_after)
        .fetch_optional(&mut *tx)
        .await?;
        Some(match existing {
            Some(token)=>token,
            None=>sqlx::query_scalar("INSERT INTO oj_judge_cursors(submission_id,legacy_after_id) VALUES($1,$2) RETURNING token")
                .bind(id).bind(legacy_after).fetch_one(&mut *tx).await?
        })
    } else {
        None
    };
    let items: Vec<Value> = rows.into_iter().map(|(_, _, body)| body).collect();
    audit_page(&mut tx, actor.user_id, &h, &items).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"nextCursor":next,"hasMore":more,"items":items}),
    ))
}
/// 본인 소유 제출을 ID로 조회하며 대상이 없으면 404를 반환한다.
async fn detail(State(a): State<App>, h: HeaderMap, Path(id): Path<i64>) -> Reply {
    Ok(Json(
        records(&a, &h, 0, Some(id))
            .await?
            .pop()
            .ok_or_else(missing)?,
    ))
}
/// 채점기가 확인한 리비전과 최종 판정·점수다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Grade {
    expected_revision: i64,
    verdict: String,
    score: i32,
}
/// 허용된 판정과 0
/// 100점 범위를 검사한다. 아직 대기 상태이고 리비전이 일치하는 제출에 처음 도착한 최종 결과만 기록한다.
async fn result(
    State(app): State<App>,
    h: HeaderMap,
    Path(id): Path<i64>,
    Json(r): Json<Grade>,
) -> Reply {
    let actor = app.actor(&h, "oj.manage").await?;
    if !matches!(
        r.verdict.as_str(),
        "ACCEPTED" | "WRONG_ANSWER" | "TIME_LIMIT" | "RUNTIME_ERROR" | "COMPILE_ERROR"
    ) || !(0..=100).contains(&r.score)
    {
        return Err(invalid());
    }
    let revision:i64=sqlx::query_scalar("INSERT INTO oj_results(submission_id,revision,verdict,score,actor_id)
        SELECT $1,revision+1,$3,$4,$5 FROM (SELECT * FROM oj_results WHERE submission_id=$1 ORDER BY revision DESC LIMIT 1) r WHERE r.revision=$2 AND r.verdict='QUEUED' ON CONFLICT DO NOTHING RETURNING revision")
        .bind(id).bind(r.expected_revision).bind(r.verdict).bind(r.score).bind(actor.user_id).fetch_optional(&app.db).await?.ok_or_else(conflict)?;
    Ok(Json(json!({"revision":revision})))
}
