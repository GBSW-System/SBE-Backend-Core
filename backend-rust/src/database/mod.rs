mod initialize_db;
#[cfg(test)]
mod tests;

use futures::{StreamExt, TryStreamExt, stream};
use sqlx::{PgPool, query_scalar};

#[derive(Clone)]
pub struct Database {
    // PgPool의 clone은 같은 풀을 공유한다.
    pool: PgPool,
}

pub enum ReadMode {
    Sequential,
    Parallel,
}

// 핸들러가 검사할 수 있는 서비스 설정 권한을 두 가지로 제한한다.
pub(crate) enum ConfigurationAction {
    Read,
    Write,
}

// 어떤 조회를 할 지와 필요한 인자를 하나의 값으로 묶는다.
pub enum ReadQuery {
    ServiceName(String),       // 서비스 code로 이름 조회
    EnrolledCount(i32),        // 학년도로 재학 중인 학생 수 조회
    ServiceConfiguration(i64), // 서비스 ID로 설정 조회
    ServiceConfigurationAt { service_id: i64, revision: i64 }, // 서비스 하나의 과거 설정을 지정한 리비전으로 조회
}

// SQL 결과 행을 컬럼 이름에 맞춰 이 구조체로 변환한다.
#[derive(sqlx::FromRow)]
pub struct ServiceConfigRow {
    pub configuration: Option<serde_json::Value>,
    pub configuration_revision: i64,
}

// 서로 다른 조회 결과를 하나의 read() 함수에서 반환하기 위한 enum.
pub enum ReadResult {
    ServiceName(Option<String>),
    EnrolledCount(i64),
    ServiceConfiguration(Option<ServiceConfigRow>),
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigUpdateError {
    #[error("서비스를 찾을 수 없습니다. (id={0})")]
    NotFound(i64),

    #[error("설정이 이미 변경되었습니다. (요청 리버전 {expected}, 현재 {current})")]
    RevisionConflict { expected: i64, current: i64 },

    // #[from] 덕분에 SQLx 오류에 ?를 사용하면 이 변형으로 변환된다.
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigRestoreError {
    #[error("서비스 {0}을 찾을 수 없습니다.")]
    ServiceNotFound(i64),

    #[error("리비전 충돌 (요청 {expected}, 현재 {current})")]
    RevisionConflict { expected: i64, current: i64 },

    #[error("서비스 {service_id}의 리비전 {revision}을 찾을 수 없습니다.")]
    SourceRevisionNotFound { service_id: i64, revision: i64 },

    // SQLx가 반환한 연결·쿼리·제약 조건 오류를 ?로 전달한다.
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

const CONFIGURATION_HISTORY_PAGE_SIZE: usize = 20;

pub struct ConfigurationRevisionPage {
    // 최신 리비전부터 담는다.
    pub revisions: Vec<i64>,

    // 다음 호출의 before_revision에 넣을 값, 마지막 페이지면 None이다.
    pub next_before_revision: Option<i64>,
}
impl Database {
    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    #[cfg(test)]
    pub(crate) fn from_pool(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn read(&self, query: ReadQuery) -> Result<ReadResult, sqlx::Error> {
        match query {
            ReadQuery::ServiceName(code) => {
                // query_scalar는 결과에서 값 한 개를 읽는다.
                // bind(code)는 SQL의 $1 자리에 값을 별도로 전달했다.
                let name = sqlx::query_scalar("SELECT name FROM services WHERE code = $1")
                    .bind(code)
                    .fetch_optional(&self.pool) // 행이 없을 수 있다.
                    .await?;

                Ok(ReadResult::ServiceName(name))
            }

            ReadQuery::EnrolledCount(year) => {
                // COUNT(*)는 조건을 만족하는 행이 없어도 값 0인 한 행을 반환한다.
                let count = sqlx::query_scalar("SELECT COUNT(*) FROM enrollments
                                                                   WHERE academic_year = $1 AND status = 'ENROLLED'")
                    .bind(year)
                    .fetch_one(&self.pool)
                    .await?;

                Ok(ReadResult::EnrolledCount(count))
            }

            ReadQuery::ServiceConfiguration(service_id) => {
                // query_as는 여러 컬럼을 ServiceConfigRow 한 개로 매핑한다.
                let row = sqlx::query_as::<_, ServiceConfigRow>(
                    "SELECT configuration, configuration_revision
                            FROM services
                            WHERE id = $1",
                )
                .bind(service_id)
                .fetch_optional(&self.pool)
                .await?;

                Ok(ReadResult::ServiceConfiguration(row))
            }

            ReadQuery::ServiceConfigurationAt {
                service_id,
                revision,
            } => {
                // 서비스마다 리비전 1이 있을 수 있으므로 두 값을 함께 조회한다.
                let row = sqlx::query_as::<_, ServiceConfigRow>(
                    "SELECT configuration, revision AS configuration_revision
                         FROM service_configuration_versions
                         WHERE service_id = $1 AND revision = $2",
                )
                .bind(service_id)
                .bind(revision)
                .fetch_optional(&self.pool)
                .await?;

                Ok(ReadResult::ServiceConfiguration(row))
            }
        }
    }

    pub async fn list_configuration_revisions(
        &self,
        service_id: i64,
        before_revision: Option<i64>,
    ) -> Result<ConfigurationRevisionPage, sqlx::Error> {
        // 첫 번째 페이지는 None, 두 번째 페이지부터는 직전 페이지의 마지막 번호를 받는다.
        let mut revisions = sqlx::query_scalar::<_, i64>(
            "SELECT revision
                 FROM service_configuration_versions
                 WHERE service_id = $1
                    AND ($2::bigint IS NULL OR revision < $2)
                ORDER BY revision DESC
                                  LIMIT $3",
        )
        .bind(service_id)
        .bind(before_revision)
        .bind((CONFIGURATION_HISTORY_PAGE_SIZE + 1) as i64)
        .fetch_all(&self.pool)
        .await?;

        // 21번 째 행이 있어야 다음 페이지가 있다. 사용자에게는 20개의 행만 돌려준다.
        let next_before_revision = if revisions.len() > CONFIGURATION_HISTORY_PAGE_SIZE {
            revisions.truncate(CONFIGURATION_HISTORY_PAGE_SIZE);
            revisions.last().copied()
        } else {
            None
        };

        Ok(ConfigurationRevisionPage {
            revisions,
            next_before_revision,
        })
    }
    pub async fn read_many(
        &self,
        queries: Vec<ReadQuery>,
        mode: ReadMode,
    ) -> Result<Vec<ReadResult>, sqlx::Error> {
        let concurrency = match mode {
            ReadMode::Sequential => 1, // 하나가 끝나면 다음 조회 진행
            ReadMode::Parallel => 4,   // 최대 4개의 조회를 동시에 진행
        };

        stream::iter(queries)
            .map(|q| self.read(q)) // 각 조회를 비동기 작업으로 바꾼다.
            .buffered(concurrency) // 동시 실행해도 반환 순서는 입력 순서이다.
            .try_collect() // 성공 결과를 Vec으로 모으고 오류는 전달한다.
            .await
    }

    pub async fn is_ready(&self) -> bool {
        // 실제로 풀에서 연결을 얻어 PostgresSQL이 응답하는지 확인한다.
        let probe = sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(&self.pool);

        // 2초 안에 쿼리까지 성공해서 실제 값 1을 받은 경우만 true다.
        matches!(
            tokio::time::timeout(std::time::Duration::from_secs(2), probe).await,
            Ok(Ok(1))
        )
    }

    pub async fn update_service_configuration(
        &self,
        service_id: i64,
        expected_revision: i64,
        configuration: Option<&serde_json::Value>,
        changed_by: i64,
    ) -> Result<i64, ConfigUpdateError> {
        let new_revision = sqlx::query_scalar::<_, i64>(
            r#"
        WITH updated AS (
            UPDATE services
            SET configuration = $3,
                configuration_revision = configuration_revision + 1
            WHERE id = $1
              AND configuration_revision = $2
            RETURNING id, configuration_revision, configuration
        )
        INSERT INTO service_configuration_versions
            (service_id, revision, configuration, changed_by)
        SELECT id, configuration_revision, configuration, $4
        FROM updated
        RETURNING revision
        "#,
        )
        .bind(service_id)
        .bind(expected_revision)
        .bind(configuration)
        .bind(changed_by)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(revision) = new_revision {
            return Ok(revision); // 변경과 이력 저장이 모두 성공했다.
        }

        // 0행 변경에는 두 가지 이유가 있다.
        // 서비스가 사라졌거나, 서비스는 있지만 리비전이 이미 달라졌다.
        let current = sqlx::query_scalar::<_, i64>(
            "SELECT configuration_revision FROM services WHERE id = $1",
        )
        .bind(service_id)
        .fetch_optional(&self.pool)
        .await?;

        match current {
            Some(current) => Err(ConfigUpdateError::RevisionConflict {
                expected: expected_revision,
                current,
            }),
            None => Err(ConfigUpdateError::NotFound(service_id)),
        }
    }

    pub async fn restore_service_configuration(
        &self,
        service_id: i64,
        expected_revision: i64,
        source_revision: i64,
        changed_by: i64,
    ) -> Result<i64, ConfigRestoreError> {
        let mut tx = self.pool.begin().await?;

        // 이 서비스의 현재 리비전을 읽고, 트랜잭션이 끝날 때까지 행을 잠근다.
        let current = sqlx::query_scalar::<_, i64>(
            "SELECT configuration_revision FROM services WHERE id = $1 FOR NO KEY UPDATE",
        )
            .bind(service_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(ConfigRestoreError::ServiceNotFound(service_id))?;

        // 호출자가 설정을 본 뒤에 다른 사람이 수정했다면 복원을 중단한다.
        if current != expected_revision {
            return Err(ConfigRestoreError::RevisionConflict {
                expected: expected_revision,
                current,
            });
        }

        // 같은 트랜잭션에서 실행한다. 여기서 0행이면 복사할 원본 이력이 없다.
        let revision = sqlx::query_scalar::<_, i64>(
            include_str!("restore_service_configuration.sql"),
        )
            .bind(service_id)         // $1: 대상 서비스
            .bind(expected_revision)  // $2: 호출자가 확인한 현재 리비전
            .bind(source_revision)    // $3: 복원할 과거 리비전
            .bind(changed_by)         // $4: 인증된 작업자의 사용자 ID
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(ConfigRestoreError::SourceRevisionNotFound {
                service_id,
                revision: source_revision,
            })?;

        tx.commit().await?;
        Ok(revision)
    }

    // action에 따라 설정 조회(Read) 또는 수정(Write) 권한을 검사한다.
    pub(crate) async fn configuration_access(
        &self,
        token_hash: &[u8; 32],
        service_id: i64,
        action: ConfigurationAction,
    ) -> Result<Option<(i64, bool)>, sqlx::Error> {
        let action_name = match action {
            ConfigurationAction::Read => "read",
            ConfigurationAction::Write => "write",
        };

        // include_str()는 빌드할 때 SQL 파일의 내용을 문자열로 포함한다.
        // 결과 튜플의 첫 값은 사용자 ID, 두 번째 값은 쓰기 허용 여부다.
        sqlx::query_as::<_, (i64, bool)>(include_str!("configuration_access.sql"))
            .bind(token_hash.as_slice())
            .bind(service_id)
            .bind(action_name)
            .fetch_optional(&self.pool)
            .await
    }
}
