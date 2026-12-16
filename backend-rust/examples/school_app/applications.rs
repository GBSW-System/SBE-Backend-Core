//! 기숙사 지원과 철회·배정 결정을 사용자별로 구분하고 변경 이력을 보존하는 예제다.

use super::*;
/// 본인 지원 조회·등록·철회와 관리자 검토 목록·결정 라우트를 기숙사 API에 연결한다.
pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/terms", get(terms))
        .route("/applications", get(mine).post(apply))
        .route("/applications/{id}/withdraw", post(withdraw))
        .route("/admin/applications", get(inbox))
        .route("/admin/applications/{id}/decision", put(decide))
}
/// 학생에게 현재 신청 가능한 학기를 제공한다. 학기 개설은 운영자가 서비스 DB에서 관리한다.
async fn terms(State(app): State<App>, h: HeaderMap) -> Reply {
    app.actor(&h, "dormitory.self").await?;
    let names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM dorm_terms WHERE accepting ORDER BY id")
            .fetch_all(&app.db)
            .await?;
    Ok(Json(json!({"items":names})))
}
/// 사용자가 기숙사에 지원할 학기 식별값이다.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Application {
    term: String,
}
/// 자기 위임과 멱등 키를 확인한다. 같은 키·학기의 재전송은 같은 지원을 반환하고 다른 학기를 보내면 충돌 처리한다.
async fn apply(State(app): State<App>, h: HeaderMap, Json(r): Json<Application>) -> Reply {
    let user = app.actor(&h, "dormitory.self").await?.user_id;
    let key = request_key(&h)?;
    if !clean(&r.term, 64) {
        return Err(invalid());
    }
    let mut tx = app.db.begin().await?;
    let (term_id, accepting): (i64, bool) = sqlx::query_as(
        "SELECT id,accepting FROM dorm_terms WHERE term_key=dorm_term_key($1) FOR SHARE",
    )
    .bind(&r.term)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(invalid)?;
    let existing: Option<(i64, i64)> = sqlx::query_as(
        "SELECT id,term_id FROM dorm_applications WHERE user_id=$1 AND request_id=$2",
    )
    .bind(user)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?;
    let id = match existing {
        Some((id, old_term)) if old_term == term_id => id,
        Some(_) => return Err(conflict()),
        None if !accepting => return Err(invalid()),
        None => sqlx::query_scalar(
            "INSERT INTO dorm_applications(user_id,term,term_id,request_id)
             SELECT $1,name,id,$3 FROM dorm_terms WHERE id=$2
             ON CONFLICT(user_id,request_id) DO UPDATE SET request_id=EXCLUDED.request_id
             WHERE dorm_applications.term_id=EXCLUDED.term_id RETURNING id",
        )
        .bind(user)
        .bind(term_id)
        .bind(key)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(conflict)?,
    };
    sqlx::query("INSERT INTO dorm_decisions(application_id,revision,state,actor_id) VALUES($1,1,'APPLIED',$2) ON CONFLICT DO NOTHING")
        .bind(id).bind(user).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"id":id,"revision":1})))
}
/// 관리자인지에 따라 전체 또는 본인 지원만 읽고 각 지원의 최신 결정 상태와 페이지 경계를 반환한다.
async fn list(app: App, h: HeaderMap, p: Page, admin: bool) -> Reply {
    let actor = app
        .actor(
            &h,
            if admin {
                "dormitory.manage"
            } else {
                "dormitory.self"
            },
        )
        .await?;
    let mut tx = app.db.begin().await?;
    let items=sqlx::query_scalar("SELECT jsonb_build_object('id',a.id,'userId',a.user_id,'term',a.term,'state',d.state,'revision',d.revision,'room',d.room)
       FROM dorm_applications a CROSS JOIN LATERAL (SELECT * FROM dorm_decisions WHERE application_id=a.id ORDER BY revision DESC LIMIT 1) d
       WHERE ($1 OR a.user_id=$2) AND a.id>$3 ORDER BY a.id LIMIT 51")
        .bind(admin).bind(actor.user_id).bind(cursor(&p)?).fetch_all(&mut *tx).await?;
    if admin {
        audit_page(&mut tx, actor.user_id, &h, &items).await?;
    }
    tx.commit().await?;
    Ok(listing(items))
}
/// 본인의 위임으로 해당 사용자가 제출한 지원 목록을 조회한다.
async fn mine(State(app): State<App>, h: HeaderMap, Query(p): Query<Page>) -> Reply {
    list(app, h, p, false).await
}
/// 기숙사 관리 권한으로 여러 사용자의 지원을 페이지로 조회한다.
async fn inbox(State(app): State<App>, h: HeaderMap, Query(p): Query<Page>) -> Reply {
    list(app, h, p, true).await
}
/// 철회 요청자가 마지막으로 확인한 지원 상태의 리비전이다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Change {
    expected_revision: i64,
}
/// 기대 리비전과 새 상태, 배정할 호실을 담은 상태 변경 요청이다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Decision {
    expected_revision: i64,
    state: String,
    room: Option<String>,
}
/// 대상 지원을 잠근 뒤 소유자와 이전 상태를 확인한다. 현재 신청 상태 및 리비전이 일치해야 다음 결정 행을 추가한다.
async fn transition(app: App, h: HeaderMap, id: i64, r: Decision, admin: bool) -> Reply {
    let actor = app
        .actor(
            &h,
            if admin {
                "dormitory.manage"
            } else {
                "dormitory.self"
            },
        )
        .await?;
    let mut tx = app.db.begin().await?;
    sqlx::query("SELECT id FROM dorm_applications WHERE id=$1 AND ($2 OR user_id=$3) FOR UPDATE")
        .bind(id)
        .bind(admin)
        .bind(actor.user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(missing)?;
    let revision:i64=sqlx::query_scalar("INSERT INTO dorm_decisions(application_id,revision,state,room,actor_id)
        SELECT $1,d.revision+1,$3,$4,$5 FROM (SELECT revision,state FROM dorm_decisions WHERE application_id=$1 ORDER BY revision DESC LIMIT 1) d WHERE d.revision=$2 AND d.state='APPLIED' RETURNING revision")
        .bind(id).bind(r.expected_revision).bind(r.state).bind(r.room).bind(actor.user_id).fetch_optional(&mut *tx).await?.ok_or_else(conflict)?;
    tx.commit().await?;
    Ok(Json(json!({"id":id,"revision":revision})))
}
/// 신청자 자신의 지원을 지정한 리비전에서 철회 상태로 전환한다.
async fn withdraw(
    State(app): State<App>,
    h: HeaderMap,
    Path(id): Path<i64>,
    Json(r): Json<Change>,
) -> Reply {
    transition(
        app,
        h,
        id,
        Decision {
            expected_revision: r.expected_revision,
            state: "WITHDRAWN".into(),
            room: None,
        },
        false,
    )
    .await
}
/// 관리자의 승인·거절 상태와 호실 조합을 검증해 결정 이력을 추가한다.
async fn decide(
    State(app): State<App>,
    h: HeaderMap,
    Path(id): Path<i64>,
    Json(r): Json<Decision>,
) -> Reply {
    if !matches!(r.state.as_str(), "APPROVED" | "DECLINED")
        || (r.state == "APPROVED") != r.room.is_some()
        || r.room.as_ref().is_some_and(|s| !clean(s, 80))
    {
        return Err(invalid());
    }
    transition(app, h, id, r, true).await
}
