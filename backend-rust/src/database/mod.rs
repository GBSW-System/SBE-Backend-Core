//! SQLx 풀을 공유하며 서비스 설정의 현재 값, 변경 이력, 리비전 충돌을 일관되게 처리한다.

mod initialize_db;
#[cfg(test)]
mod tests;

#[cfg(test)]
use futures_util::{StreamExt, TryStreamExt, stream};
use sqlx::PgPool;

/// 도메인과 RPC 핸들러가 같은 PostgreSQL 풀을 사용할 수 있게 하는 핸들이다.
#[derive(Clone)]
pub struct Database {
    // PgPool의 clone은 같은 풀을 공유한다.
    pool: PgPool,
}

/// 여러 SELECT를 차례로 실행하거나 최대 네 건까지 동시에 실행하는 정책이다.
#[cfg(test)]
pub enum ReadMode {
    Sequential,
    Parallel,
}

/// 서비스 설정에 대해 검사할 읽기 또는 쓰기 권한을 나타낸다.
pub(crate) enum ConfigurationAction {
    Read,
    Write,
}

/// 서비스 이름, 재학생 수, 현재 설정, 특정 리비전 설정에 필요한 조회 조건을 담는다.
pub enum ReadQuery {
    #[cfg(test)]
    ServiceName(String), // 서비스 code로 이름 조회
    #[cfg(test)]
    EnrolledCount(i32), // 학년도로 재학 중인 학생 수 조회
    ServiceConfiguration(i64), // 서비스 ID로 설정 조회
    ServiceConfigurationAt {
        service_id: i64,
        revision: i64,
    }, // 서비스 하나의 과거 설정을 지정한 리비전으로 조회
}

/// 설정 JSON과 그 값의 리비전을 한 행에서 읽는다. SQL NULL과 JSON null을 구분한다.
#[derive(sqlx::FromRow)]
pub struct ServiceConfigRow {
    pub configuration: Option<serde_json::Value>,
    pub configuration_revision: i64,
}

/// 호출한 SELECT의 종류에 따라 이름, 인원수 또는 설정 행을 반환한다.
pub enum ReadResult {
    #[cfg(test)]
    ServiceName(Option<String>),
    #[cfg(test)]
    EnrolledCount(i64),
    ServiceConfiguration(Option<ServiceConfigRow>),
}

/// 설정 저장 실패를 서비스 누락, 기대 리비전 충돌, DB 오류로 구분한다.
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

/// 복원에 실패한 원인이 서비스·원본 이력 누락인지, 동시 변경인지, DB 오류인지 나타낸다.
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

/// 내림차순 리비전 번호와 다음 페이지 요청에 쓸 경계 번호를 함께 반환한다.
pub struct ConfigurationRevisionPage {
    // 최신 리비전부터 담는다.
    pub revisions: Vec<i64>,

    // 다음 호출의 before_revision에 넣을 값, 마지막 페이지면 None이다.
    pub next_before_revision: Option<i64>,
}
impl Database {
    /// 현재 서비스 트랜잭션을 시작하거나 SQL을 실행할 때 쓸 공유 풀을 빌려준다.
    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// SQLx가 격리한 테스트용 풀을 받아 실제 핸들러와 같은 DB 인터페이스를 만든다.
    #[cfg(test)]
    pub(crate) fn from_pool(pool: PgPool) -> Self {
        Self { pool }
    }

    /// 조회 종류에 맞는 SQL만 실행한다. 단일 행이 없는 경우 이름과 설정은 None이고 집계 결과는 0이다.
    #[cfg(test)]
    pub async fn read(&self, query: ReadQuery) -> Result<ReadResult, sqlx::Error> {
        Self::read_on(&mut *self.pool.acquire().await?, query).await
    }

    pub async fn read_on(
        db: &mut sqlx::PgConnection,
        query: ReadQuery,
    ) -> Result<ReadResult, sqlx::Error> {
        match query {
            #[cfg(test)]
            ReadQuery::ServiceName(code) => {
                // query_scalar는 결과에서 값 한 개를 읽는다.
                // bind(code)는 SQL의 $1 자리에 값을 별도로 전달했다.
                let name = sqlx::query_scalar("SELECT name FROM services WHERE code = $1")
                    .bind(code)
                    .fetch_optional(&mut *db) // 행이 없을 수 있다.
                    .await?;

                Ok(ReadResult::ServiceName(name))
            }

            #[cfg(test)]
            ReadQuery::EnrolledCount(year) => {
                // COUNT(*)는 조건을 만족하는 행이 없어도 값 0인 한 행을 반환한다.
                let count = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM enrollments WHERE academic_year = $1 AND status = 'ENROLLED'",
                )
                .bind(year)
                .fetch_one(&mut *db)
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
                .fetch_optional(&mut *db)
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
                .fetch_optional(&mut *db)
                .await?;

                Ok(ReadResult::ServiceConfiguration(row))
            }
        }
    }

    /// 한 서비스에서 커서보다 작은 번호를 최신순으로 최대 20개 반환한다. 한 행을 더 읽어 다음 페이지의 존재를 판단한다.
    #[cfg(test)]
    pub async fn list_configuration_revisions(
        &self,
        service_id: i64,
        before_revision: Option<i64>,
    ) -> Result<ConfigurationRevisionPage, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let result =
            Self::list_configuration_revisions_on(&mut tx, service_id, before_revision).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn list_configuration_revisions_on(
        db: &mut sqlx::PgConnection,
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
        .fetch_all(&mut *db)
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
    /// 여러 조회를 지정한 동시성으로 실행하고 입력 순서대로 결과를 반환한다. 어느 조회든 실패하면 SQLx 오류를 호출자에게 전달한다.
    #[cfg(test)]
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

    /// 풀에서 연결을 얻어 실행한 SELECT 1이 2초 안에 성공하는지 확인한다.
    pub async fn is_ready(&self) -> bool {
        // 실제로 풀에서 연결을 얻어 PostgresSQL이 응답하는지 확인한다.
        let probe = sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(&self.pool);

        // 2초 안에 쿼리까지 성공해서 실제 값 1을 받은 경우만 true다.
        matches!(
            tokio::time::timeout(std::time::Duration::from_secs(2), probe).await,
            Ok(Ok(1))
        )
    }

    /// 기대 리비전이 현재 값과 일치할 때 새 설정과 변경자의 이력을 한 SQL 문으로 저장하고 새 리비전을 반환한다.
    #[cfg(test)]
    pub async fn update_service_configuration(
        &self,
        service_id: i64,
        expected_revision: i64,
        configuration: Option<&serde_json::Value>,
        changed_by: i64,
    ) -> Result<i64, ConfigUpdateError> {
        let mut tx = self.pool.begin().await?;
        let result = Self::update_service_configuration_on(
            &mut tx,
            service_id,
            expected_revision,
            configuration,
            changed_by,
        )
        .await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn update_service_configuration_on(
        db: &mut sqlx::PgConnection,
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
        .fetch_optional(&mut *db)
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
        .fetch_optional(&mut *db)
        .await?;

        match current {
            Some(current) => Err(ConfigUpdateError::RevisionConflict {
                expected: expected_revision,
                current,
            }),
            None => Err(ConfigUpdateError::NotFound(service_id)),
        }
    }

    /// 원본 리비전의 값을 새 리비전으로 복사한다. 기대 리비전 충돌과 원본 부재를 서로 다른 오류로 돌려준다.
    #[cfg(test)]
    pub async fn restore_service_configuration(
        &self,
        service_id: i64,
        expected_revision: i64,
        source_revision: i64,
        changed_by: i64,
    ) -> Result<i64, ConfigRestoreError> {
        let mut tx = self.pool.begin().await?;
        let result = Self::restore_service_configuration_on(
            &mut tx,
            service_id,
            expected_revision,
            source_revision,
            changed_by,
        )
        .await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn restore_service_configuration_on(
        db: &mut sqlx::PgConnection,
        service_id: i64,
        expected_revision: i64,
        source_revision: i64,
        changed_by: i64,
    ) -> Result<i64, ConfigRestoreError> {
        // 이 서비스의 현재 리비전을 읽고, 트랜잭션이 끝날 때까지 행을 잠근다.
        let current = sqlx::query_scalar::<_, i64>(
            "SELECT configuration_revision FROM services WHERE id = $1 FOR NO KEY UPDATE",
        )
        .bind(service_id)
        .fetch_optional(&mut *db)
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
        let revision =
            sqlx::query_scalar::<_, i64>(include_str!("restore_service_configuration.sql"))
                .bind(service_id) // $1: 대상 서비스
                .bind(expected_revision) // $2: 호출자가 확인한 현재 리비전
                .bind(source_revision) // $3: 복원할 과거 리비전
                .bind(changed_by) // $4: 인증된 작업자의 사용자 ID
                .fetch_optional(&mut *db)
                .await?
                .ok_or(ConfigRestoreError::SourceRevisionNotFound {
                    service_id,
                    revision: source_revision,
                })?;

        Ok(revision)
    }

    /// 유효한 세션이면 사용자 ID와 해당 서비스에 대한 `action`의 허용 여부를 반환하고, 세션이 없으면 `None`을 반환한다.
    #[cfg(test)]
    pub(crate) async fn configuration_access(
        &self,
        token_hash: &[u8; 32],
        service_id: i64,
        action: ConfigurationAction,
    ) -> Result<Option<(i64, bool)>, sqlx::Error> {
        Self::configuration_access_on(
            &mut *self.pool.acquire().await?,
            token_hash,
            service_id,
            action,
        )
        .await
    }
    pub(crate) async fn configuration_access_on(
        db: &mut sqlx::PgConnection,
        token_hash: &[u8; 32],
        service_id: i64,
        action: ConfigurationAction,
    ) -> Result<Option<(i64, bool)>, sqlx::Error> {
        let action_name = match action {
            ConfigurationAction::Read => "read",
            ConfigurationAction::Write => "write",
        };

        // include_str()는 빌드할 때 SQL 파일의 내용을 문자열로 포함한다.
        sqlx::query_as::<_, (i64, bool)>(include_str!("configuration_access.sql"))
            .bind(token_hash.as_slice())
            .bind(service_id)
            .bind(action_name)
            .fetch_optional(&mut *db)
            .await
    }
}
