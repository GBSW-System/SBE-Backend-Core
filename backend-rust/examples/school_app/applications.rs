use super::*;
pub(super) fn routes() -> Router<App> {
    Router::new().nest(
        "/api/dorm",
        Router::new()
            .route("/applications", get(mine).post(apply))
            .route("/applications/{id}/withdraw", post(withdraw))
            .route("/admin/applications", get(inbox))
            .route("/admin/applications/{id}/decision", put(decide)),
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Application {
    term: String,
}
async fn apply(State(app): State<App>, h: HeaderMap, Json(r): Json<Application>) -> Reply {
    let user = app.actor(&h, "dormitory.self").await?.user_id;
    let key = request_key(&h)?;
    if !clean(&r.term, 64) {
        return Err(invalid());
    }
    let mut tx = app.db.begin().await?;
    let row:Option<(i64,String)>=sqlx::query_as("INSERT INTO dorm_applications(user_id,term,request_id) VALUES($1,$2,$3)
        ON CONFLICT(user_id,request_id) DO UPDATE SET request_id=EXCLUDED.request_id RETURNING id,term")
        .bind(user).bind(&r.term).bind(key).fetch_optional(&mut *tx).await?;
    let (id, term) = row.ok_or_else(conflict)?;
    if term != r.term {
        return Err(conflict());
    }
    sqlx::query("INSERT INTO dorm_decisions(application_id,revision,state,actor_id) VALUES($1,1,'APPLIED',$2) ON CONFLICT DO NOTHING")
        .bind(id).bind(user).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"id":id,"revision":1})))
}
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
    let items=sqlx::query_scalar("SELECT jsonb_build_object('id',a.id,'userId',a.user_id,'term',a.term,'state',d.state,'revision',d.revision,'room',d.room)
       FROM dorm_applications a CROSS JOIN LATERAL (SELECT * FROM dorm_decisions WHERE application_id=a.id ORDER BY revision DESC LIMIT 1) d
       WHERE ($1 OR a.user_id=$2) AND a.id>$3 ORDER BY a.id LIMIT 51")
        .bind(admin).bind(actor.user_id).bind(cursor(&p)?).fetch_all(&app.db).await?;
    Ok(listing(items))
}
async fn mine(State(app): State<App>, h: HeaderMap, Query(p): Query<Page>) -> Reply {
    list(app, h, p, false).await
}
async fn inbox(State(app): State<App>, h: HeaderMap, Query(p): Query<Page>) -> Reply {
    list(app, h, p, true).await
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Change {
    expected_revision: i64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Decision {
    expected_revision: i64,
    state: String,
    room: Option<String>,
}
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
