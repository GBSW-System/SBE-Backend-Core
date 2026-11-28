use tracing_subscriber::EnvFilter;

// 서버 시작 시 한 번 호출한다.
// 이후 tracing 로그는 한 줄에 JSON 하나로 출력된다.
pub(crate) fn init() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("sbe_backend=info"));
    
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .json()
        .init();
}

pub(crate) fn log_db_error(operation: &str, service_id: Option<i64>, error: &sqlx::Error) {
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
        kind,
        sqlstate = sqlstate.as_deref(),
        "DB 작업 실패"
    );
}