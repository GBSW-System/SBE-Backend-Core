//! 코어가 사용할 PostgreSQL 연결 풀을 열고 내장 마이그레이션을 적용한다.

use super::Database;
use sqlx::postgres::PgPoolOptions;
use std::time::Duration;

impl Database {
    /// 주어진 PostgreSQL URL로 최대 8개의 연결을 공유할 풀을 연다. 마이그레이션까지 성공한 뒤에만 DB 핸들을 반환한다.
    pub async fn connect(url: &str) -> Result<Self, sqlx::Error> {
        let pool = PgPoolOptions::new()
            .max_connections(8) // 이 풀의 최대 연결 수
            .acquire_timeout(Duration::from_secs(5)) // 연결 확보를 기다리는 제한 시간
            .connect(url)
            .await?;

        // 빌드에 포함된 migrations를 읽고, 아직 적용하지 않은 버전을 적용한다.
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self { pool } )
    }
}