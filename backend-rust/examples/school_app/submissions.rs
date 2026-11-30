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
/// 일반 조회에는 본인 제출만, 채점 큐에는 대기 중인 제출만 선택한다. 채점 큐 응답에는 채점에 필요한 소스 코드도 포함된다.
async fn records(
    app: &App,
    h: &HeaderMap,
    after: i64,
    id: Option<i64>,
    judge: bool,
) -> Result<Vec<Value>, ApiError> {
    let actor = app
        .actor(h, if judge { "oj.manage" } else { "oj.self" })
        .await?;
    let rows=sqlx::query_scalar("SELECT jsonb_build_object('id',s.id,'problemCode',s.problem_code,'problemRevision',s.problem_revision,'language',s.language,
        'verdict',r.verdict,'score',r.score,'revision',r.revision) || CASE WHEN $1 THEN jsonb_build_object('sourceCode',s.source_code) ELSE '{}'::jsonb END
        FROM oj_submissions s CROSS JOIN LATERAL (SELECT * FROM oj_results WHERE submission_id=s.id ORDER BY revision DESC LIMIT 1) r
        WHERE (($1 AND r.verdict='QUEUED') OR (NOT $1 AND s.user_id=$2)) AND ($3::bigint IS NULL OR s.id=$3) AND s.id>$4 ORDER BY s.id LIMIT 51")
        .bind(judge).bind(actor.user_id).bind(id).bind(after).fetch_all(&app.db).await?;
    Ok(rows)
}
/// 본인의 제출과 최신 판정 요약을 커서 이후부터 조회한다.
async fn mine(State(a): State<App>, h: HeaderMap, Query(p): Query<Page>) -> Reply {
    Ok(listing(records(&a, &h, cursor(&p)?, None, false).await?))
}
/// 채점 관리 위임으로 아직 판정되지 않은 제출을 소스 코드와 함께 페이지로 반환한다.
async fn queue(State(a): State<App>, h: HeaderMap, Query(p): Query<Page>) -> Reply {
    Ok(listing(records(&a, &h, cursor(&p)?, None, true).await?))
}
/// 본인 소유 제출을 ID로 조회하며 대상이 없으면 404를 반환한다.
async fn detail(State(a): State<App>, h: HeaderMap, Path(id): Path<i64>) -> Reply {
    Ok(Json(
        records(&a, &h, 0, Some(id), false)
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
