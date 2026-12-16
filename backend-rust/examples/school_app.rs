//! 같은 실행 파일을 서비스마다 별도 프로세스로 실행한다.
//! SCHOOL_APP=timetable|meals|dormitory|oj, SCHOOL_APP_LISTEN, SBE_API_URL, SBE_SERVICE_TOKEN과
//! <서비스명 대문자>_DATABASE_URL을 설정하고 cargo run --example school_app 으로 실행한다.
//! SCHOOL_APP_BASE_PATH를 설정하면 예제의 API 접두사를 선택할 수 있다.
//! 사용자는 /api/sbe/me/delegations에서 받은 짧은 토큰을 이 서비스의 Authorization 헤더로 보낸다.
#[path = "support/core_url.rs"]
mod core_url;

use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use reqwest::{Client, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{env, time::Duration};
use time::{Date, Duration as Days};
use uuid::Uuid;

#[path = "school_app/applications.rs"]
mod applications;
#[path = "school_app/schedule.rs"]
mod schedule;
#[path = "school_app/submissions.rs"]
mod submissions;

/// 각 요청에서 공유할 서비스 전용 DB 풀, 코어 HTTP 클라이언트, 위임 확인 주소와 서비스 계정 토큰이다.
#[derive(Clone)]
struct App {
    db: PgPool,
    client: Client,
    resolve: Url,
    service_token: String,
}
/// 코어가 위임 토큰에서 확인한 사용자 ID와 시간표 조회용 날짜별 학급 정보다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Subject {
    user_id: i64,
    #[serde(default)]
    days: Vec<DayClass>,
}
/// 한 날짜에 허용된 학급 배정이다. 배정이 없는 날짜에는 학급 ID가 비어 있다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DayClass {
    date: Date,
    class_id: Option<i64>,
}

/// HTTP 상태와 호출자에게 공개할 짧은 오류 코드를 함께 담는다.
struct ApiError(StatusCode, &'static str);
/// 성공 시 JSON 본문을, 실패 시 서비스 오류를 돌려주는 라우트의 공통 결과형이다.
type Reply = Result<Json<Value>, ApiError>;
impl IntoResponse for ApiError {
    /// 오류 상태를 사용하고 JSON 본문의 code 필드에 공개용 코드만 담는다.
    fn into_response(self) -> Response {
        (self.0, Json(json!({"code":self.1}))).into_response()
    }
}
impl From<sqlx::Error> for ApiError {
    /// DB 고유 제약 위반은 충돌로 변환하고 그 밖의 SQLx 오류는 내부 저장 오류로 처리한다.
    fn from(error: sqlx::Error) -> Self {
        if error
            .as_database_error()
            .is_some_and(|d| d.is_unique_violation())
        {
            return conflict();
        }
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, "STORAGE_ERROR")
    }
}
/// 날짜·식별자·본문 등 입력 검사가 실패했을 때 HTTP 400을 만든다.
fn invalid() -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT")
}
/// 기대 리비전이나 상태가 맞지 않을 때 호출자에게 HTTP 409를 반환한다.
fn conflict() -> ApiError {
    ApiError(StatusCode::CONFLICT, "REVISION_OR_STATE_CONFLICT")
}
/// 찾을 수 없는 리소스를 HTTP 404로 표현한다.
fn missing() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "NOT_FOUND")
}
/// 표시용 문자열의 최대 문자 수와 제어 문자 여부를 검증하고 공백뿐인 값을 배제한다.
fn clean(s: &str, n: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= n && !s.chars().any(char::is_control)
}
/// 멱등 요청 헤더에서 UUID를 읽는다. 헤더가 없거나 UUID로 해석할 수 없으면 입력 오류를 반환한다.
fn request_key(headers: &HeaderMap) -> Result<Uuid, ApiError> {
    headers
        .get("idempotency-key")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(invalid)
}
impl App {
    /// 주간 학급 정보 없이도 처리할 수 있는 요청에서 지정한 scope의 위임 사용자를 확인한다.
    async fn actor(&self, headers: &HeaderMap, scope: &str) -> Result<Subject, ApiError> {
        self.resolve_subject(headers, scope, None).await
    }
    /// 사용자 위임 토큰과 요청 범위, 선택한 주를 본문에 넣고 서비스 계정 자격으로 코어에 검증을 요청한다.
    async fn resolve_subject(
        &self,
        headers: &HeaderMap,
        scope: &str,
        week: Option<Date>,
    ) -> Result<Subject, ApiError> {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.strip_prefix("Bearer "))
            .filter(|t| t.len() == 51 && t.starts_with("sbe_dlg_"))
            .ok_or(ApiError(StatusCode::UNAUTHORIZED, "DELEGATION_REQUIRED"))?;
        let mut call = self
            .client
            .post(self.resolve.clone())
            .bearer_auth(&self.service_token)
            .json(&json!({"token":token,"scope":scope,"weekOf":week}));
        if let Some(id) = headers
            .get("x-request-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| Uuid::parse_str(v).ok())
        {
            call = call.header("x-request-id", id.to_string());
        }
        let response = call
            .send()
            .await
            .map_err(|_| ApiError(StatusCode::SERVICE_UNAVAILABLE, "CORE_UNAVAILABLE"))?;
        match response.status() {
            StatusCode::OK => response
                .json()
                .await
                .map_err(|_| ApiError(StatusCode::BAD_GATEWAY, "CORE_RESPONSE_INVALID")),
            StatusCode::UNAUTHORIZED => {
                Err(ApiError(StatusCode::UNAUTHORIZED, "DELEGATION_INVALID"))
            }
            StatusCode::FORBIDDEN => Err(ApiError(StatusCode::FORBIDDEN, "PERMISSION_DENIED")),
            _ => Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "CORE_UNAVAILABLE",
            )),
        }
    }
}
/// ID 오름차순 목록에서 직전 항목을 가리키는 after 커서를 읽는다. 생략하면 0이다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Page {
    #[serde(default)]
    after: i64,
}
/// 0 이상인 목록 시작 커서를 반환하고 음수 경계를 거부한다.
fn cursor(p: &Page) -> Result<i64, ApiError> {
    if p.after >= 0 {
        Ok(p.after)
    } else {
        Err(invalid())
    }
}
/// 조회 결과를 최대 50개로 자르고 마지막 ID와 다음 페이지 존재 여부를 JSON에 담는다.
async fn audit_page(
    db: &mut sqlx::PgConnection,
    actor: i64,
    headers: &HeaderMap,
    items: &[Value],
) -> Result<(), sqlx::Error> {
    let ids: Vec<i64> = items
        .iter()
        .take(50)
        .filter_map(|row| row["id"].as_i64())
        .collect();
    let request_id = headers
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| Uuid::parse_str(v).ok())
        .unwrap_or_else(Uuid::new_v4);
    sqlx::query("INSERT INTO admin_read_audit(actor_id,request_id,viewed_ids) VALUES($1,$2,$3)")
        .bind(actor)
        .bind(request_id)
        .bind(ids)
        .execute(db)
        .await?;
    Ok(())
}

fn listing(mut items: Vec<Value>) -> Json<Value> {
    let more = items.len() > 50;
    items.truncate(50);
    Json(json!({"nextCursor":items.last().map(|o|&o["id"]),"hasMore":more,"items":items}))
}

fn mount_routes(base_path: &str, routes: Router<App>) -> Result<Router<App>> {
    ensure!(
        base_path.strip_prefix('/').is_some_and(|path| {
            path.split('/').all(|segment| {
                !segment.is_empty()
                    && segment
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            })
        }),
        "SCHOOL_APP_BASE_PATH에는 슬래시로 나눈 경로만 지정하세요."
    );
    Ok(Router::new().nest(base_path, routes))
}

/// 환경설정에서 서비스 종류를 골라 전용 DB에 마이그레이션을 적용하고 해당 API 라우터를 실행한다.
#[tokio::main]
async fn main() -> Result<()> {
    let kind = env::var("SCHOOL_APP").context("SCHOOL_APP 설정이 필요합니다.")?;
    let (routes, migrations, default_base_path) = match kind.as_str() {
        "timetable" => (
            schedule::timetable(),
            sqlx::migrate!("./examples/timetable_migrations"),
            "/api/stbe",
        ),
        "meals" => (
            schedule::meals(),
            sqlx::migrate!("./examples/meals_migrations"),
            "/api/meals",
        ),
        "dormitory" => (
            applications::routes(),
            sqlx::migrate!("./examples/dormitory_migrations"),
            "/api/dorm",
        ),
        "oj" => (
            submissions::routes(),
            sqlx::migrate!("./examples/oj_migrations"),
            "/api/oj",
        ),
        _ => anyhow::bail!("지원하지 않는 SCHOOL_APP입니다."),
    };
    let base_path = env::var("SCHOOL_APP_BASE_PATH").unwrap_or_else(|_| default_base_path.into());
    let app = mount_routes(&base_path, routes)?;
    let url = core_url::core_api_base(&env::var("SBE_API_URL")?)?;
    let service_token = env::var("SBE_SERVICE_TOKEN")?;
    let db = PgPoolOptions::new()
        .max_connections(6)
        .connect(&env::var(format!("{}_DATABASE_URL", kind.to_uppercase()))?)
        .await
        .context("서비스 DB 연결 실패")?;
    let is_core: bool =
        sqlx::query_scalar("SELECT to_regclass('public.user_sessions') IS NOT NULL")
            .fetch_one(&db)
            .await?;
    ensure!(!is_core, "서비스 전용 DB를 지정하세요.");
    migrations.run(&db).await?;
    let state = App {
        db,
        service_token,
        resolve: url.join("service-account/delegations/resolve")?,
        client: Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(4))
            .build()?,
    };
    let addr: std::net::SocketAddr = env::var("SCHOOL_APP_LISTEN")
        .unwrap_or_else(|_| "127.0.0.1:8090".into())
        .parse()?;
    ensure!(
        addr.ip().is_loopback(),
        "예제 HTTP 리스너는 루프백에만 열 수 있습니다. 외부 접근에는 HTTPS 프록시를 사용하세요."
    );
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(
        listener,
        app.layer(DefaultBodyLimit::max(384 * 1024))
            .layer(axum::middleware::from_fn(
                |mut request: axum::extract::Request, next: axum::middleware::Next| async move {
                    let id = axum::http::HeaderValue::from_str(&Uuid::new_v4().to_string())
                        .expect("UUID is ASCII");
                    request.headers_mut().insert("x-request-id", id.clone());
                    let mut response = next.run(request).await;
                    response.headers_mut().insert("x-request-id", id);
                    response
                },
            ))
            .layer(axum::middleware::map_response(
                |mut res: Response| async move {
                    res.headers_mut().insert(
                        header::CACHE_CONTROL,
                        axum::http::HeaderValue::from_static("no-store"),
                    );
                    res
                },
            ))
            .with_state(state),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    Ok(())
}

#[cfg(test)]
#[path = "school_app/tests.rs"]
mod tests;
