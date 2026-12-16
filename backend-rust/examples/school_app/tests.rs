//! 모의 코어의 위임 판정과 실제 전용 DB를 조합해 서브 서비스 HTTP 경로의 권한·리비전·멱등성을 검증한다.

use super::*;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request};
use tower::ServiceExt;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_partial_json, header as matches_header, method, path},
};

const STUDENT: &str = "sbe_dlg_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER: &str = "sbe_dlg_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const ADMIN: &str = "sbe_dlg_ccccccccccccccccccccccccccccccccccccccccccc";
const RESOLVE: &str = "/api/sbe/service-account/delegations/resolve";

/// 서비스 계정 헤더와 위임 요청 본문이 예상과 일치할 때 지정한 사용자·배정 정보를 반환하도록 모의 코어를 설정한다.
async fn authorize(core: &MockServer, service: &str, request: Value, subject: Value) {
    Mock::given(method("POST"))
        .and(path(RESOLVE))
        .and(matches_header("authorization", format!("Bearer {service}")))
        .and(body_partial_json(request))
        .respond_with(ResponseTemplate::new(200).set_body_json(subject))
        .mount(core)
        .await;
}

/// 특정 사용자 위임 토큰과 scope가 거절되는 HTTP 403 응답을 준비한다.
async fn deny(core: &MockServer, service: &str, token: &str, scope: &str) {
    Mock::given(method("POST"))
        .and(path(RESOLVE))
        .and(matches_header("authorization", format!("Bearer {service}")))
        .and(body_partial_json(json!({"token":token,"scope":scope})))
        .respond_with(ResponseTemplate::new(403))
        .mount(core)
        .await;
}

/// 테스트 DB 풀과 모의 코어의 위임 확인 주소를 해당 서비스의 상태에 연결한다.
fn service_state(pool: &PgPool, core: &MockServer, service: &str) -> Result<App> {
    Ok(App {
        db: pool.clone(),
        client: Client::builder().timeout(Duration::from_secs(3)).build()?,
        resolve: core_url::core_api_base_with_policy(&core.uri(), true)?
            .join("service-account/delegations/resolve")?,
        service_token: service.into(),
    })
}

/// 사용자 위임 헤더와 선택적 JSON·멱등 키로 실제 Axum 라우터를 호출하고 응답 상태와 본문을 읽는다. 위임 확인은 모의 코어가 맡는다.
async fn call(
    router: &Router,
    method: Method,
    path: &str,
    token: &str,
    body: Option<Value>,
    key: Option<Uuid>,
    expected: StatusCode,
) -> Result<Value> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    if let Some(key) = key {
        request = request.header("idempotency-key", key.to_string());
    }
    let request = match body {
        Some(data) => request
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(data.to_string()))?,
        None => request.body(Body::empty())?,
    };
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 64 * 1024).await?;
    assert_eq!(
        status,
        expected,
        "{path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    if bytes.is_empty() {
        Ok(Value::Null)
    } else {
        Ok(serde_json::from_slice(&bytes)?)
    }
}

/// 한 주 중간에 반이 바뀐 학생에게 날짜별로 당시 소속 학급의 수업만 반환하는지 검증한다.
#[sqlx::test(migrations = "./examples/timetable_migrations")]
async fn transfer_week_selects_own_class_for_each_date(pool: PgPool) -> Result<()> {
    let core = MockServer::start().await;
    let dates: Vec<_> = (0..7)
        .map(|n| time::macros::date!(2024 - 03 - 04) + Days::days(n))
        .collect();
    let days:Vec<_>=dates.iter().enumerate().map(|(i,date)|json!({"date":date,"classId":match i {0|1=>Some(10),2..=4=>Some(20),_=>None}})).collect();
    authorize(
        &core,
        "timetable",
        json!({"scope":"timetable.self","token":STUDENT,"weekOf":"2024-03-04"}),
        json!({"userId":7,"days":days}),
    )
    .await;
    // 두 학급이 같은 교시에 수업하므로 최근 배정 한 건을 일주일 전체에 적용하면 실패한다.
    sqlx::query("INSERT INTO timetable_lesson_versions(class_id,lesson_date,period,revision,subject,actor_id)
      VALUES(10,'2024-03-05',1,1,'Previous',9),(10,'2024-03-05',1,2,'Math',9),
            (20,'2024-03-05',1,1,'Other A',9),(10,'2024-03-06',1,1,'Other B',9),(20,'2024-03-06',1,1,'Korean',9),
            (20,'2024-03-07',1,1,'Cancelled',9),(20,'2024-03-07',1,2,NULL,9),
            (20,'2024-03-09',1,1,'Unassigned',9)").execute(&pool).await?;
    let app = mount_routes("/api/stbe", schedule::timetable())?.with_state(service_state(
        &pool,
        &core,
        "timetable",
    )?);
    let week = call(
        &app,
        Method::GET,
        "/api/stbe/me/week?date=2024-03-07",
        STUDENT,
        None,
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(week["weekStart"], "2024-03-04");
    let lessons = week["lessons"].as_array().unwrap();
    assert_eq!(lessons.len(), 2);
    assert_eq!(
        (
            &lessons[0]["subject"],
            &lessons[0]["classId"],
            &lessons[0]["revision"]
        ),
        (&json!("Math"), &json!(10), &json!(2))
    );
    assert_eq!(
        (&lessons[1]["subject"], &lessons[1]["classId"]),
        (&json!("Korean"), &json!(20))
    );
    Ok(())
}

/// 같은 요청 키의 재전송은 제출을 복제하지 않고 같은 제출에 최종 채점이 한 번만 기록되는지 확인한다.
#[sqlx::test(migrations = "./examples/oj_migrations")]
async fn one_submission_per_key_and_single_final_verdict(pool: PgPool) -> Result<()> {
    let core = MockServer::start().await;
    for (token, scope, id) in [
        (STUDENT, "oj.self", 7),
        (OTHER, "oj.self", 8),
        (ADMIN, "oj.manage", 9),
    ] {
        authorize(
            &core,
            "oj",
            json!({"scope":scope,"token":token}),
            json!({"userId":id}),
        )
        .await;
    }
    deny(&core, "oj", STUDENT, "oj.manage").await;
    let app = mount_routes("/api/oj", submissions::routes())?
        .with_state(service_state(&pool, &core, "oj")?);
    let problem = json!({"expectedRevision":0,"title":"Addition","active":true});
    call(
        &app,
        Method::PUT,
        "/api/oj/problems/add",
        ADMIN,
        Some(problem),
        None,
        StatusCode::OK,
    )
    .await?;
    let key = Uuid::new_v4();
    let src = json!({"problemCode":"add","language":"python","sourceCode":"print(4)"});
    let submit = || {
        call(
            &app,
            Method::POST,
            "/api/oj/submissions",
            STUDENT,
            Some(src.clone()),
            Some(key),
            StatusCode::OK,
        )
    };
    let (first, replay) = tokio::try_join!(submit(), submit())?;
    assert_eq!(first, replay);
    let id = first["id"].as_i64().unwrap();
    let mut changed = src;
    changed["sourceCode"] = json!("print(5)");
    call(
        &app,
        Method::POST,
        "/api/oj/submissions",
        STUDENT,
        Some(changed),
        Some(key),
        StatusCode::CONFLICT,
    )
    .await?;
    let detail = format!("/api/oj/submissions/{id}");
    call(
        &app,
        Method::GET,
        &detail,
        OTHER,
        None,
        None,
        StatusCode::NOT_FOUND,
    )
    .await?;
    let queued = call(
        &app,
        Method::GET,
        "/api/oj/admin/submissions",
        ADMIN,
        None,
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(queued["items"].as_array().unwrap().len(), 1);
    assert_eq!(queued["items"][0]["sourceCode"], "print(4)");
    let (reader, viewed): (i64, Vec<i64>) =
        sqlx::query_as("SELECT actor_id,viewed_ids FROM admin_read_audit ORDER BY id DESC LIMIT 1")
            .fetch_one(&pool)
            .await?;
    assert_eq!((reader, viewed), (9, vec![id]));
    let result = format!("/api/oj/admin/submissions/{id}/result");
    let grade = json!({"expectedRevision":1,"verdict":"ACCEPTED","score":100});
    call(
        &app,
        Method::PUT,
        &result,
        STUDENT,
        Some(grade.clone()),
        None,
        StatusCode::FORBIDDEN,
    )
    .await?;
    call(
        &app,
        Method::PUT,
        &result,
        ADMIN,
        Some(grade.clone()),
        None,
        StatusCode::OK,
    )
    .await?;
    call(
        &app,
        Method::PUT,
        &result,
        ADMIN,
        Some(grade),
        None,
        StatusCode::CONFLICT,
    )
    .await?;
    let completed = call(
        &app,
        Method::GET,
        &detail,
        STUDENT,
        None,
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        (
            &completed["verdict"],
            &completed["score"],
            &completed["revision"]
        ),
        (&json!("ACCEPTED"), &json!(100), &json!(2))
    );
    assert!(completed.get("sourceCode").is_none());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM oj_results WHERE submission_id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await?,
        2
    );
    sqlx::query("INSERT INTO oj_submissions(user_id,request_id,problem_code,problem_revision,language,source_code)
        SELECT 7,gen_random_uuid(),'add',1,'python','pass' FROM generate_series(1,32)").execute(&pool).await?;
    call(
        &app,
        Method::POST,
        "/api/oj/submissions",
        STUDENT,
        Some(json!({"problemCode":"add","language":"python","sourceCode":"pass"})),
        Some(Uuid::new_v4()),
        StatusCode::TOO_MANY_REQUESTS,
    )
    .await?;
    Ok(())
}

/// 기존 제출의 숫자 커서를 이어서 읽고, 같은 사용자의 제출을 차례마다 한 건씩 제공한다.
#[sqlx::test(migrations = false)]
async fn oj_judge_queue_preserves_turns_and_legacy_cursors(pool: PgPool) -> Result<()> {
    sqlx::raw_sql(include_str!("../oj_migrations/0001_submissions.sql"))
        .execute(&pool)
        .await?;
    sqlx::raw_sql("INSERT INTO oj_problems VALUES('sum',1,'Sum',true,9,now());
        INSERT INTO oj_submissions(user_id,request_id,problem_code,problem_revision,language,source_code)
        SELECT CASE WHEN n<=32 THEN 7 ELSE 8 END,gen_random_uuid(),'sum',1,'python','answer'
        FROM generate_series(1,56)n ORDER BY n;
        INSERT INTO oj_results(submission_id,revision,verdict,actor_id) SELECT id,1,'QUEUED',user_id FROM oj_submissions;")
        .execute(&pool).await?;
    sqlx::raw_sql(include_str!(
        "../oj_migrations/0002_submission_limits_and_access.sql"
    ))
    .execute(&pool)
    .await?;
    let core = MockServer::start().await;
    authorize(
        &core,
        "oj",
        json!({"scope":"oj.manage","token":ADMIN}),
        json!({"userId":9}),
    )
    .await;
    let app = mount_routes("/api/oj", submissions::routes())?
        .with_state(service_state(&pool, &core, "oj")?);
    let url = "/api/oj/admin/submissions";
    let page = call(&app, Method::GET, url, ADMIN, None, None, StatusCode::OK).await?;
    let first: Vec<i64> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect();
    assert_eq!(&first[..6], &[1, 33, 2, 34, 3, 35]);
    assert_eq!(first.len(), 50);
    assert_eq!(page["hasMore"], true);
    let next = page["nextCursor"].as_i64().unwrap();
    assert!(next > 56);
    let legacy = call(
        &app,
        Method::GET,
        &format!("{url}?after=1"),
        ADMIN,
        None,
        None,
        StatusCode::OK,
    )
    .await?;
    let legacy_items = legacy["items"].as_array().unwrap();
    assert_eq!(legacy_items[0]["id"], 33);
    assert!(legacy_items.iter().all(|r| r["id"] != 1));
    // 직전 페이지의 마지막 항목이 채점돼도 위치는 남고, 새 학생은 이미 반환한 페이지 뒤에 합류한다.
    sqlx::query("INSERT INTO oj_results(submission_id,revision,verdict,score,actor_id) VALUES($1,2,'ACCEPTED',100,9)")
        .bind(*first.last().unwrap()).execute(&pool).await?;
    sqlx::raw_sql("WITH inserted AS (
        INSERT INTO oj_submissions(user_id,request_id,problem_code,problem_revision,language,source_code)
        VALUES(11,gen_random_uuid(),'sum',1,'java','answer') RETURNING id)
        INSERT INTO oj_results(submission_id,revision,verdict,actor_id) SELECT id,1,'QUEUED',11 FROM inserted;")
        .execute(&pool).await?;
    let path = format!("{url}?after={next}");
    let page = call(&app, Method::GET, &path, ADMIN, None, None, StatusCode::OK).await?;
    let rest: Vec<i64> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect();
    assert_eq!(rest.len(), 7);
    assert!(rest.iter().all(|id| !first.contains(id)));
    assert!(rest.contains(&57));
    assert_eq!(
        page,
        call(&app, Method::GET, &path, ADMIN, None, None, StatusCode::OK).await?
    );
    let path = format!("{url}?after={}", legacy["nextCursor"].as_i64().unwrap());
    let resumed = call(&app, Method::GET, &path, ADMIN, None, None, StatusCode::OK).await?;
    assert!(
        resumed["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["id"] != 1)
    );
    Ok(())
}

/// 기숙사 지원 재요청과 다른 학생의 신청 철회, 오래된 리비전의 상태 변경을 구분해 처리하는지 확인한다.
#[sqlx::test(migrations = "./examples/dormitory_migrations")]
async fn dormitory_duplicate_and_cross_student_withdrawal(pool: PgPool) -> Result<()> {
    sqlx::query("INSERT INTO dorm_terms(name,accepting) VALUES ('2024 spring', true)")
        .execute(&pool)
        .await?;
    let core = MockServer::start().await;
    for (token, id) in [(STUDENT, 7), (OTHER, 8)] {
        authorize(
            &core,
            "dormitory",
            json!({"scope":"dormitory.self","token":token}),
            json!({"userId":id}),
        )
        .await;
    }
    deny(&core, "dormitory", STUDENT, "dormitory.manage").await;
    authorize(
        &core,
        "dormitory",
        json!({"scope":"dormitory.manage","token":ADMIN}),
        json!({"userId":9}),
    )
    .await;
    let app = mount_routes("/api/dorm", applications::routes())?.with_state(service_state(
        &pool,
        &core,
        "dormitory",
    )?);
    let path = "/api/dorm/applications";
    let key = Uuid::new_v4();
    let term = || Some(json!({"term":"2024 spring"}));
    let first = call(
        &app,
        Method::POST,
        path,
        STUDENT,
        term(),
        Some(key),
        StatusCode::OK,
    )
    .await?;
    let again = call(
        &app,
        Method::POST,
        path,
        STUDENT,
        term(),
        Some(key),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(first, again);
    call(
        &app,
        Method::POST,
        path,
        STUDENT,
        term(),
        Some(Uuid::new_v4()),
        StatusCode::CONFLICT,
    )
    .await?;
    call(
        &app,
        Method::GET,
        "/api/dorm/admin/applications",
        STUDENT,
        None,
        None,
        StatusCode::FORBIDDEN,
    )
    .await?;
    call(
        &app,
        Method::GET,
        "/api/dorm/admin/applications",
        ADMIN,
        None,
        None,
        StatusCode::OK,
    )
    .await?;
    let (reader, viewed): (i64, Vec<i64>) =
        sqlx::query_as("SELECT actor_id,viewed_ids FROM admin_read_audit")
            .fetch_one(&pool)
            .await?;
    assert_eq!((reader, viewed), (9, vec![first["id"].as_i64().unwrap()]));
    call(
        &app,
        Method::POST,
        path,
        STUDENT,
        Some(json!({"term":" 2024   SPRING "})),
        Some(Uuid::new_v4()),
        StatusCode::CONFLICT,
    )
    .await?;
    call(
        &app,
        Method::POST,
        path,
        STUDENT,
        Some(json!({"term":"closed"})),
        Some(Uuid::new_v4()),
        StatusCode::BAD_REQUEST,
    )
    .await?;
    let withdraw = format!("{path}/{}/withdraw", first["id"]);
    let revision = || Some(json!({"expectedRevision":1}));
    call(
        &app,
        Method::POST,
        &withdraw,
        OTHER,
        revision(),
        None,
        StatusCode::NOT_FOUND,
    )
    .await?;
    let own = call(&app, Method::GET, path, OTHER, None, None, StatusCode::OK).await?;
    assert_eq!(own["items"], json!([]));
    call(
        &app,
        Method::POST,
        &withdraw,
        STUDENT,
        revision(),
        None,
        StatusCode::OK,
    )
    .await?;
    let own = call(&app, Method::GET, path, STUDENT, None, None, StatusCode::OK).await?;
    assert_eq!(own["items"][0]["state"], "WITHDRAWN");
    Ok(())
}

/// 급식 인스턴스의 경로와 권한이 구분되고 과거 리비전의 메뉴 수정이 최신 식단을 덮어쓸 수 없는지 검증한다.
#[sqlx::test(migrations = "./examples/meals_migrations")]
async fn meals_instance_isolated_and_stale_menu_cannot_overwrite(pool: PgPool) -> Result<()> {
    let core = MockServer::start().await;
    authorize(
        &core,
        "meals",
        json!({"scope":"meals.manage","token":ADMIN}),
        json!({"userId":9}),
    )
    .await;
    authorize(
        &core,
        "meals",
        json!({"scope":"meals.read","token":STUDENT}),
        json!({"userId":7}),
    )
    .await;
    deny(&core, "meals", STUDENT, "meals.manage").await;
    let app = mount_routes("/api/example-meals", schedule::meals())?
        .with_state(service_state(&pool, &core, "meals")?);
    // 급식 인스턴스는 급식 마이그레이션·경로만 사용한다.
    let isolated:bool=sqlx::query_scalar("SELECT to_regclass('public.meal_versions') IS NOT NULL
       AND to_regclass('public.user_sessions') IS NULL AND to_regclass('public.oj_submissions') IS NULL
       AND to_regclass('public.dorm_applications') IS NULL AND to_regclass('public.timetable_lesson_versions') IS NULL").fetch_one(&pool).await?;
    assert!(isolated);
    call(
        &app,
        Method::GET,
        "/api/oj/submissions",
        STUDENT,
        None,
        None,
        StatusCode::NOT_FOUND,
    )
    .await?;
    let path = "/api/example-meals/meals/2024-03-04";
    let menu =
        |rev, dish| Some(json!({"expectedRevision":rev,"items":[{"name":dish,"allergens":[]}]}));
    call(
        &app,
        Method::PUT,
        path,
        STUDENT,
        menu(0, "rice"),
        None,
        StatusCode::FORBIDDEN,
    )
    .await?;
    call(
        &app,
        Method::PUT,
        path,
        ADMIN,
        menu(0, "rice"),
        None,
        StatusCode::OK,
    )
    .await?;
    call(
        &app,
        Method::PUT,
        path,
        ADMIN,
        menu(1, "soup"),
        None,
        StatusCode::OK,
    )
    .await?;
    call(
        &app,
        Method::PUT,
        path,
        ADMIN,
        menu(1, "stale"),
        None,
        StatusCode::CONFLICT,
    )
    .await?;
    let current = call(
        &app,
        Method::GET,
        "/api/example-meals/meals?date=2024-03-04",
        STUDENT,
        None,
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(current["revision"], 2);
    assert_eq!(current["items"][0]["name"], "soup");
    Ok(())
}
