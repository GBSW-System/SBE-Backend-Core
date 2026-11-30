use super::*;
pub(super) fn timetable() -> Router<App> {
    Router::new().nest(
        "/api/stbe",
        Router::new()
            .route("/me/week", get(week))
            .route("/classes/{class}/lessons/{date}/{period}", put(save_lesson)),
    )
}
pub(super) fn meals() -> Router<App> {
    Router::new().nest(
        "/api/slbe",
        Router::new()
            .route("/meals", get(menu))
            .route("/meals/{day}", put(save_menu)),
    )
}
#[derive(Deserialize)]
struct Week {
    date: Option<NaiveDate>,
}
async fn week(State(app): State<App>, h: HeaderMap, Query(q): Query<Week>) -> Reply {
    let day = q
        .date
        .unwrap_or_else(|| (chrono::Utc::now() + Days::hours(9)).date_naive());
    let start = day
        .checked_sub_signed(Days::days(day.weekday().num_days_from_monday().into()))
        .ok_or_else(invalid)?;
    let subject = app
        .resolve_subject(&h, "timetable.self", Some(start))
        .await?;
    if subject.days.len() != 7 {
        return Err(ApiError(StatusCode::BAD_GATEWAY, "CORE_RESPONSE_INVALID"));
    }
    let (dates, classes): (Vec<_>, Vec<_>) =
        subject.days.iter().map(|d| (d.date, d.class_id)).unzip();
    let lessons:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('date',lesson_date,'classId',class_id,'period',period,'subject',subject,'room',room,'revision',revision)
      FROM (SELECT DISTINCT ON(lesson_date,period) l.* FROM timetable_lesson_versions l JOIN unnest($1::date[],$2::bigint[]) AS p(day,cls) ON p.day=l.lesson_date AND p.cls=l.class_id
         ORDER BY lesson_date,period,revision DESC) lessons WHERE subject IS NOT NULL ORDER BY lesson_date,period")
        .bind(dates).bind(classes).fetch_all(&app.db).await?;
    Ok(Json(json!({"weekStart":start,"lessons":lessons})))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Lesson {
    expected_revision: i64,
    subject: Option<String>,
    room: Option<String>,
}
async fn save_lesson(
    State(app): State<App>,
    h: HeaderMap,
    Path((class, date, period)): Path<(i64, NaiveDate, i16)>,
    Json(r): Json<Lesson>,
) -> Reply {
    let actor = app.actor(&h, "timetable.manage").await?;
    if class < 1
        || !(1..=20).contains(&period)
        || r.expected_revision < 0
        || r.subject.as_ref().is_some_and(|s| !clean(s, 120))
        || r.room.as_ref().is_some_and(|s| !clean(s, 80))
        || (r.room.is_some() && r.subject.is_none())
    {
        return Err(invalid());
    }
    let revision:i64=sqlx::query_scalar("INSERT INTO timetable_lesson_versions(class_id,lesson_date,period,revision,subject,room,actor_id)
      SELECT $1,$2,$3,$4::bigint+1,$5,$6,$7 WHERE COALESCE((SELECT MAX(revision) FROM timetable_lesson_versions WHERE class_id=$1 AND lesson_date=$2 AND period=$3),0)=$4
      ON CONFLICT DO NOTHING RETURNING revision")
        .bind(class).bind(date).bind(period).bind(r.expected_revision).bind(r.subject).bind(r.room).bind(actor.user_id)
        .fetch_optional(&app.db).await?.ok_or_else(conflict)?;
    Ok(Json(json!({"revision":revision})))
}
#[derive(Deserialize)]
struct MealDate {
    date: NaiveDate,
}
async fn menu(State(app): State<App>, h: HeaderMap, Query(q): Query<MealDate>) -> Reply {
    app.actor(&h, "meals.read").await?;
    let value=sqlx::query_scalar("SELECT jsonb_build_object('date',day,'revision',revision,'items',menu) FROM meal_versions WHERE day=$1 ORDER BY revision DESC LIMIT 1")
        .bind(q.date).fetch_optional(&app.db).await?.ok_or_else(missing)?;
    Ok(Json(value))
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Dish {
    name: String,
    allergens: Vec<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Menu {
    expected_revision: i64,
    items: Vec<Dish>,
}
async fn save_menu(
    State(app): State<App>,
    h: HeaderMap,
    Path(day): Path<NaiveDate>,
    Json(r): Json<Menu>,
) -> Reply {
    let actor = app.actor(&h, "meals.manage").await?;
    if r.expected_revision < 0
        || r.items.len() > 40
        || r.items.iter().any(|d| {
            !clean(&d.name, 120)
                || d.allergens.len() > 30
                || d.allergens.iter().any(|a| !clean(a, 64))
        })
    {
        return Err(invalid());
    }
    let revision:i64=sqlx::query_scalar("INSERT INTO meal_versions(day,revision,menu,actor_id) SELECT $1,$2::bigint+1,$3,$4
        WHERE COALESCE((SELECT MAX(revision) FROM meal_versions WHERE day=$1),0)=$2 ON CONFLICT DO NOTHING RETURNING revision")
        .bind(day).bind(r.expected_revision).bind(json!(r.items)).bind(actor.user_id).fetch_optional(&app.db).await?.ok_or_else(conflict)?;
    Ok(Json(json!({"revision":revision})))
}
