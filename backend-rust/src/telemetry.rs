//! 서버 로그를 JSON으로 출력하고, DB 오류를 게이트웨이의 요청 ID와 연결할 수 있는 필드로 기록한다.

use tonic::metadata::MetadataMap;
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

/// 서버 시작 시 한 번 호출해 로그 한 건을 한 줄의 JSON으로 기록하도록 설정한다.
/// 필터는 `RUST_LOG`에서 읽고, 없거나 해석할 수 없으면 `sbe_backend=info`를 사용한다.
pub(crate) fn init() {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("sbe_backend=info"));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .json()
        .init();
}

/// 게이트웨이가 보낸 x-request-id가 UUID면 이어서 사용하고, 누락되거나 형식이 다르면 새 UUID v4를 발급한다.
pub(crate) fn request_id(metadata: &MetadataMap) -> Uuid {
    metadata
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .unwrap_or_else(Uuid::new_v4)
}

/// DB 실패를 종류와 SQLSTATE로 분류한다. 업무 이름과 사용 가능한 서비스·요청 ID만 함께 기록해 SQL 본문이나 자격 증명 없이 추적할 수 있다.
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 게이트웨이가 부여한 유효한 UUID가 Rust 로그에서도 같은 값으로 사용되는지 확인한다.
    #[test]
    fn keeps_request_id_from_gateway() {
        let id = "550e8400-e29b-41d4-a716-446655440000";
        let mut metadata = MetadataMap::new();
        metadata.insert("x-request-id", id.parse().unwrap());

        // Rust가 여기서 새 ID를 발급하면 로그와 연결할 수 없다.
        assert_eq!(request_id(&metadata).to_string(), id);
    }

    /// 추적 헤더가 빠졌을 때와 유효하지 않을 때 각각 새로운 UUID v4가 생성되는지 확인한다.
    #[test]
    fn generates_request_id_for_missing_invalid_metadata() {
        let mut metadata = MetadataMap::new();
        let missing = request_id(&metadata);

        metadata.insert("x-request-id", "invalid".parse().unwrap());
        let invalid = request_id(&metadata);

        // ID가 없거나 형식이 잘못된 기존 gRPC 흐름도 각각 추적할 수 있어야한다.
        assert_eq!(missing.get_version_num(), 4);
        assert_eq!(invalid.get_version_num(), 4);
        assert_ne!(missing, invalid);
    }
}
