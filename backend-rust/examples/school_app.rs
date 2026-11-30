//! 같은 실행 파일을 서비스마다 별도 프로세스로 실행한다.
//! SCHOOL_APP=timetable|meals|dormitory|oj, SCHOOL_APP_LISTEN, SBE_API_URL, SBE_SERVICE_TOKEN과
//! <서비스명 대문자>_DATABASE_URL을 설정하고 cargo run --example school_app 으로 실행한다.
//! 사용자는 /me/delegations에서 받은 짧은 토큰을 이 서비스의 Authorization 헤더로 보낸다.
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use chrono::{Datelike, Duration as Days, NaiveDate};
use reqwest::{Client, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{env, time::Duration};
use uuid::Uuid;

#[path = "school_app/applications.rs"]
mod applications;
#[path = "school_app/schedule.rs"]
mod schedule;
#[path = "school_app/submissions.rs"]
mod submissions;

#[derive(Clone)]
struct App {
    db: PgPool,
    client: Client,
    resolve: Url,
    service_token: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Subject {
    user_id: i64,
    #[serde(default)]
    days: Vec<DayClass>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DayClass {
    date: NaiveDate,
    class_id: Option<i64>,
}

struct ApiError(StatusCode, &'static str);
type Reply = Result<Json<Value>, ApiError>;
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"code":self.1}))).into_response()
    }
}
impl From<sqlx::Error> for ApiError {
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
fn invalid() -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT")
}
fn conflict() -> ApiError {
    ApiError(StatusCode::CONFLICT, "REVISION_OR_STATE_CONFLICT")
}
fn missing() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "NOT_FOUND")
}
fn clean(s: &str, n: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= n && !s.chars().any(char::is_control)
}
fn request_key(headers: &HeaderMap) -> Result<Uuid, ApiError> {
    headers
        .get("idempotency-key")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(invalid)
}
impl App {
    async fn actor(&self, headers: &HeaderMap, scope: &str) -> Result<Subject, ApiError> {
        self.resolve_subject(headers, scope, None).await
    }
    async fn resolve_subject(
        &self,
        headers: &HeaderMap,
        scope: &str,
        week: Option<NaiveDate>,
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
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Page {
    #[serde(default)]
    after: i64,
}
fn cursor(p: &Page) -> Result<i64, ApiError> {
    if p.after >= 0 {
        Ok(p.after)
    } else {
        Err(invalid())
    }
}
fn listing(mut items: Vec<Value>) -> Json<Value> {
    let more = items.len() > 50;
    items.truncate(50);
    Json(json!({"nextCursor":items.last().map(|o|&o["id"]),"hasMore":more,"items":items}))
}
#[tokio::main]
async fn main() -> Result<()> {
    let kind = env::var("SCHOOL_APP").context("SCHOOL_APP 설정이 필요합니다.")?;
    let (app, migrations) = match kind.as_str() {
        "timetable" => (
            schedule::timetable(),
            sqlx::migrate!("./examples/timetable_migrations"),
        ),
        "meals" => (
            schedule::meals(),
            sqlx::migrate!("./examples/meals_migrations"),
        ),
        "dormitory" => (
            applications::routes(),
            sqlx::migrate!("./examples/dormitory_migrations"),
        ),
        "oj" => (
            submissions::routes(),
            sqlx::migrate!("./examples/oj_migrations"),
        ),
        _ => anyhow::bail!("지원하지 않는 SCHOOL_APP입니다."),
    };
    let url = Url::parse(&env::var("SBE_API_URL")?)?;
    let local = matches!(url.host(),Some(url::Host::Ipv4(ip)) if ip.is_loopback())
        || matches!(url.host(),Some(url::Host::Ipv6(ip)) if ip.is_loopback());
    ensure!(
        url.scheme() == "https" || (local && url.scheme() == "http"),
        "원격 코어 연결에는 HTTPS가 필요합니다."
    );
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
    let listener = tokio::net::TcpListener::bind(
        env::var("SCHOOL_APP_LISTEN").unwrap_or_else(|_| "127.0.0.1:8090".into()),
    )
    .await?;
    axum::serve(
        listener,
        app.layer(DefaultBodyLimit::max(384 * 1024))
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
