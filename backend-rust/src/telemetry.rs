use tonic::metadata::MetadataMap;
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

// 서버 시작 시 한 번 호출한다.
// 이후 tracing 로그는 한 줄에 JSON 하나로 출력된다.
pub(crate) fn init() {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("sbe_backend=info"));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .json()
        .init();
}

// Java가 보낸 UUID를 읽는다. ID가 없는 기존 gRPC 호출에도 새 ID를 부여한다.
pub(crate) fn request_id(metadata: &MetadataMap) -> Uuid {
    metadata
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .unwrap_or_else(Uuid::new_v4)
}

pub(crate) fn log_db_error(
    operation: &str,
    service_id: Option<i64>,
    request_id: Option<Uuid>,
    error: &sqlx::Error,
) {
    let kind = match error {
        sqlx::Error::PoolTimedOut => "pool_timeout",
        sqlx::Error::Io(_) => "io",
        sqlx::Error::Database(_) => "database",
        sqlx::Error::Migrate(_) => "migration",
        _ => "other",
    };

    // PostgreSQL이 오류 코드를 보낸 경우 SQLSTATE도 기록한다.
    let sqlstate = error.as_database_error().and_then(|db| db.code());

    tracing::error!(
        event = "db.error",
        operation,
        service_id,
        request_id = request_id.as_ref().map(tracing::field::display),
        kind,
        sqlstate = sqlstate.as_deref(),
        "DB 작업 실패"
    );
}
