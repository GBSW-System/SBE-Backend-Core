//! 서비스 설정의 현재 값과 변경 이력을 제공하는 gRPC 핸들러. 읽기·쓰기 권한을 구분하고 DB의 리비전 충돌을 호출자에게 전달한다.

use crate::database::ConfigurationAction;
use crate::database::{ConfigRestoreError, ConfigUpdateError};
use crate::database::{Database, ReadQuery, ReadResult};
use crate::rpc::registry::service_registry_server::ServiceRegistry;
use crate::rpc::registry::{
    GetServiceConfigurationAtRevisionRequest, GetServiceConfigurationRequest,
    GetServiceConfigurationResponse, ListServiceConfigurationRevisionsRequest,
    ListServiceConfigurationRevisionsResponse, RestoreServiceConfigurationRequest,
    RestoreServiceConfigurationResponse,
};
use crate::rpc::registry::{
    UpdateServiceConfigurationRequest, UpdateServiceConfigurationResponse,
    update_service_configuration_request::Change,
};
use crate::school_services::db_error;
use sqlx::{Postgres, Transaction};
use tonic::metadata::MetadataMap;
use tonic::{Request, Response, Status};

/// 서비스 설정 RPC가 공유 DB 풀을 통해 권한, 현재 설정 및 이력에 접근하게 한다.
pub struct RegistryHandler {
    /// 요청마다 연결을 새로 구성하지 않고 코어와 같은 SQLx 풀을 사용한다.
    db: Database,
}

impl RegistryHandler {
    /// 서버가 이미 생성한 DB 핸들을 받아 서비스 설정 핸들러에 보관한다.
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// `metadata`의 세션으로 `service_id`의 읽기 권한을 확인한다.
    /// `revision`을 생략하면 현재 값을, 번호를 지정하면 해당 이력을 반환한다.
    /// SQL NULL이면 응답 필드를 생략하고, JSON null이면 문자열 `"null"`을 보낸다.
    async fn read_configuration(
        &self,
        metadata: &MetadataMap,
        service_id: i64,
        revision: Option<i64>,
    ) -> Result<Response<GetServiceConfigurationResponse>, Status> {
        let request_id = crate::telemetry::request_id(metadata);

        // 현재 설정과 이력 모두 해당 서비스의 읽기 권한이 필요하다.
        // 권한을 먼저 확인해야 다른 서비스의 이력 존재 여부도 노출되지 않는다.
        let (mut tx, _) = self
            .require_configuration_access(
                metadata,
                service_id,
                ConfigurationAction::Read,
                request_id,
            )
            .await?;

        // 조회할 테이블과, 결과가 없을 때 돌려줄 메시지를 함께 고른다.
        let (query, missing) = match revision {
            None => (
                ReadQuery::ServiceConfiguration(service_id),
                "서비스를 찾을 수 없습니다.",
            ),
            Some(n) if n < 1 => {
                return Err(Status::invalid_argument("revision은 1 이상이어야 합니다."));
            }
            Some(revision) => (
                ReadQuery::ServiceConfigurationAt {
                    service_id,
                    revision,
                },
                "해당 서비스의 설정 리비전을 찾을 수 없습니다.",
            ),
        };

        let result = Database::read_on(&mut tx, query).await.map_err(|e| {
            crate::telemetry::log_db_error(
                "configuration.read",
                Some(service_id),
                Some(request_id),
                &e,
            );
            Status::internal("서비스 설정을 조회할 수 없습니다.")
        })?;

        let row = match result {
            ReadResult::ServiceConfiguration(Some(row)) => row,
            ReadResult::ServiceConfiguration(None) => {
                return Err(Status::not_found(missing));
            }
            #[cfg(test)]
            _ => return Err(Status::internal("조회 결과 타입이 올바르지 않습니다.")),
        };

        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(GetServiceConfigurationResponse {
            // SQL NULL이면 필드를 생략하고, JSON null이면 문자열 "null"을 보낸다.
            configuration_json: row.configuration.map(|v| v.to_string()),
            configuration_revision: row.configuration_revision,
        }))
    }
    /// 호출자에게 이 서비스의 `action`을 허용하면 설정 변경 이력에 기록할 사용자 ID를 반환한다.
    ///
    /// # Errors
    /// 무효한 세션은 `Unauthenticated`, 유효한 세션의 권한 부족은 `PermissionDenied`로 구분한다.
    /// DB 조회 실패는 원래의 `request_id`와 함께 서버에 기록한다.
    async fn require_configuration_access(
        &self,
        metadata: &MetadataMap,
        service_id: i64,
        action: ConfigurationAction,
        request_id: uuid::Uuid,
    ) -> Result<(Transaction<'static, Postgres>, i64), Status> {
        // Java가 보낸 "authorization: Bearer <세션 토큰>" 에서 토큰을 꺼낸다.
        let token_hash = crate::security_support::bearer_hash(metadata)?;

        if service_id <= 0 {
            return Err(Status::invalid_argument("service_id는 양수여야 합니다."));
        }

        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        // 권한 변경과 세션 폐기는 이 트랜잭션이 끝날 때까지 기다린다.
        crate::security_support::global_actor(&mut tx, &token_hash, "").await?;
        let (user_id, allowed) =
            Database::configuration_access_on(&mut tx, &token_hash, service_id, action)
                .await
                .map_err(|e| {
                    // DB 장애는 서버에 기록한다. 사용자 토큰은 로그에 넣지 않는다.
                    crate::telemetry::log_db_error(
                        "configuration.access",
                        Some(service_id),
                        Some(request_id),
                        &e,
                    );
                    Status::internal("서비스 설정 권한을 확인할 수 없습니다.")
                })?
                .ok_or_else(|| Status::unauthenticated("유효한 세션이 아닙니다."))?;

        if !allowed {
            return Err(Status::permission_denied(
                "이 서비스 설정에 대한 요청 권한이 없습니다.",
            ));
        }

        Ok((tx, user_id))
    }
}

/// Java 게이트웨이와 공유하는 Protobuf 계약의 각 RPC를 설정 조회·저장 동작에 연결한다.
#[tonic::async_trait]
impl ServiceRegistry for RegistryHandler {
    /// 요청 메타데이터의 세션으로 대상 서비스의 현재 설정과 리비전을 읽는다.
    async fn get_service_configuration(
        &self,
        request: Request<GetServiceConfigurationRequest>,
    ) -> Result<Response<GetServiceConfigurationResponse>, Status> {
        self.read_configuration(request.metadata(), request.get_ref().service_id, None)
            .await
    }

    /// 서비스 ID와 양의 리비전을 받아 당시 설정을 읽는다. 읽기 권한이 있어도 해당 리비전이 없으면 NotFound를 반환한다.
    async fn get_service_configuration_at_revision(
        &self,
        request: Request<GetServiceConfigurationAtRevisionRequest>,
    ) -> Result<Response<GetServiceConfigurationResponse>, Status> {
        // 본문에서 서비스 ID와 리비전을 빌려 읽고, 헤더는 권한 검사에 넘긴다.
        let input = request.get_ref();
        self.read_configuration(request.metadata(), input.service_id, Some(input.revision))
            .await
    }

    /// 현재 커서보다 오래된 설정 리비전을 페이지로 반환한다. 첫 요청은 커서를 생략하고 이후에는 응답의 다음 커서를 사용한다.
    async fn list_service_configuration_revisions(
        &self,
        request: Request<ListServiceConfigurationRevisionsRequest>,
    ) -> Result<Response<ListServiceConfigurationRevisionsResponse>, Status> {
        let req_id = crate::telemetry::request_id(request.metadata());
        let input = request.get_ref();

        // 리비전 번호 목록도 해당 서비스의 설정 읽기 권한이 필요하다.
        let (mut tx, _) = self
            .require_configuration_access(
                request.metadata(),
                input.service_id,
                ConfigurationAction::Read,
                req_id,
            )
            .await?;

        // 첫 페이지(None)는 허용하고, 직접 보낸 0과 음수는 거절한다.
        if input.before_revision.is_some_and(|rev| rev <= 0) {
            return Err(Status::invalid_argument(
                "before_revision은 1 이상이어야 합니디.",
            ));
        }

        let page = Database::list_configuration_revisions_on(
            &mut tx,
            input.service_id,
            input.before_revision,
        )
        .await
        .map_err(|e| {
            crate::telemetry::log_db_error(
                "configuration.list_revision",
                Some(input.service_id),
                Some(req_id),
                &e,
            );
            Status::internal("서비스 설정 리비전 목록을 조회할 수 없습니다.")
        })?;

        // 빈 페이지도 정상 응답이다, DB에서 계산한 다음 커서를 그대로 전달한다.
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(ListServiceConfigurationRevisionsResponse {
            revisions: page.revisions,
            next_before_revision: page.next_before_revision,
        }))
    }

    /// `source_revision`에 저장된 값을 새 리비전으로 복원하고 새 번호를 반환한다.
    /// `expected_revision`은 사용자가 마지막으로 읽은 현재 리비전이다.
    /// 그 사이 다른 쓰기가 커밋됐으면 `Aborted`를 반환해 그 변경을 보존한다.
    async fn restore_service_configuration(
        &self,
        request: Request<RestoreServiceConfigurationRequest>,
    ) -> Result<Response<RestoreServiceConfigurationResponse>, Status> {
        let req_id = crate::telemetry::request_id(request.metadata());
        let input = request.get_ref();
        let service_id = input.service_id;

        // 쓰기 권한을 확인하고, 인증된 세션의 사용자 ID를 작업자로 받는다.
        let (mut tx, actor) = self
            .require_configuration_access(
                request.metadata(),
                service_id,
                ConfigurationAction::Write,
                req_id,
            )
            .await?;

        let expected = input.expected_revision.filter(|r| *r >= 0).ok_or_else(|| {
            Status::invalid_argument("expected_revision은 필수이며 0 이상이어야 합니다.")
        })?;

        if input.source_revision <= 0 {
            return Err(Status::invalid_argument(
                "source_revision은 1 이상이어야 합니다.",
            ));
        }

        let revision = Database::restore_service_configuration_on(
            &mut tx,
            service_id,
            expected,
            input.source_revision,
            actor,
        )
        .await
        .map_err(|e| match e {
            ConfigRestoreError::ServiceNotFound(_) => {
                Status::not_found("서비스를 찾을 수 없습니다.")
            }

            ConfigRestoreError::SourceRevisionNotFound { .. } => {
                Status::not_found("복원할 원본 리비전을 찾을 수 없습니다.")
            }

            ConfigRestoreError::RevisionConflict { expected, current } => {
                Status::aborted(format!("요청 리비전 {expected}, 현재 리비전 {current}"))
            }

            ConfigRestoreError::Database(err)
                if err.as_database_error().and_then(|e| e.constraint())
                    == Some("configuration_history_quota") =>
            {
                Status::resource_exhausted("서비스의 설정 이력 저장 한도에 도달했습니다.")
            }
            ConfigRestoreError::Database(err)
                if err.as_database_error().and_then(|error| error.constraint())
                    == Some("chk_service_config_schema") =>
            {
                Status::invalid_argument("서비스 설정 스키마와 일치하지 않습니다.")
            }
            ConfigRestoreError::Database(err) => {
                // DB 오류는 같은 요청 ID로 서버 로그에서 추적할 수 있다.
                crate::telemetry::log_db_error(
                    "configuration.restore",
                    Some(service_id),
                    Some(req_id),
                    &err,
                );

                Status::internal("서비스 설정을 복원할 수 없습니다.")
            }
        })?;

        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(RestoreServiceConfigurationResponse {
            configuration_revision: revision,
        }))
    }

    /// 설정 JSON 교체와 설정 지우기를 Protobuf의 서로 다른 변경 요청으로 받아 새 리비전을 반환한다.
    /// 쓰기 권한을 확인해 얻은 사용자 ID를 함께 저장한다. 기대 리비전이 이미 지났으면
    /// `Aborted`, 새 값이 설정 스키마를 위반하면 `InvalidArgument`가 된다.
    async fn update_service_configuration(
        &self,
        request: Request<UpdateServiceConfigurationRequest>,
    ) -> Result<Response<UpdateServiceConfigurationResponse>, Status> {
        let request_id = crate::telemetry::request_id(request.metadata());
        let service_id = request.get_ref().service_id;

        // 수정에는 같은 서비스의 write 권한이 필요하다.
        // 반환된 user_id는 아래 DB 저장 호출에서 changed_by로 사용한다.
        let (mut tx, user_id) = self
            .require_configuration_access(
                request.metadata(),
                service_id,
                ConfigurationAction::Write,
                request_id,
            )
            .await?;

        // 헤더를 다 사용했으므로 이제 본문을 소유한 값으로 꺼낸다.
        let input = request.into_inner();

        // 실제 원본의 지역 변수 철자는 excepted_revision이다.
        // 실제 proto 필드 excepted_revision은 호출자가 읽은 버전을 뜻한다.
        let excepted_revision = input
            .expected_revision
            .ok_or_else(|| Status::invalid_argument("excepted_revision이 필요힙니다."))?;

        if excepted_revision < 0 {
            return Err(Status::invalid_argument(
                "except_revision은 0 이상이어야 합니다.",
            ));
        }

        // proto의 oneof가 Rust에서는 Option<Change>로 생성된다.
        let configuration: Option<serde_json::Value> = match input.change {
            Some(Change::ConfigurationJson(json)) => {
                if json.len() > 65_536 {
                    return Err(Status::resource_exhausted("설정은 64 KiB 이하여야 합니다."));
                }
                let value = serde_json::from_str(&json).map_err(|_| {
                    Status::invalid_argument("configuration_json의 JSON 형식이 잘못되었습니다.")
                })?;
                Some(value) // JSON 문자열 "null"도 Some(Value::Null)이 된다.
            }

            Some(Change::ClearConfiguration(())) => None, // SQL NULL로 저장한다.
            None => {
                return Err(Status::invalid_argument(
                    "configuration_json 또는 clear_configuration을 지정하세요.",
                ));
            }
        };

        let new_revision = Database::update_service_configuration_on(
            &mut tx,
            service_id,
            excepted_revision,
            configuration.as_ref(), // Option<Value>를 Option<&Value>로 빌려온다.
            user_id,                // 검증된 세션에서 얻은 변경자 ID
        )
        .await
        .map_err(|e| match e {
            ConfigUpdateError::NotFound(_) => Status::not_found("서비스를 찾을 수 없습니다."),
            ConfigUpdateError::RevisionConflict { expected, current } => Status::aborted(format!(
                "설정이 이미 변경되었습니다. 요청 리비전 {expected}, 현재 리비전 {current}"
            )),
            ConfigUpdateError::Database(e)
                if e.as_database_error().and_then(|e| e.constraint())
                    == Some("configuration_history_quota") =>
            {
                Status::resource_exhausted("서비스의 설정 이력 저장 한도에 도달했습니다.")
            }
            ConfigUpdateError::Database(e)
                if e.as_database_error().and_then(|error| error.constraint())
                    == Some("chk_service_config_schema") =>
            {
                Status::invalid_argument("서비스 설정 스키마와 일치하지 않습니다.")
            }
            ConfigUpdateError::Database(e) => {
                crate::telemetry::log_db_error(
                    "configuration.write",
                    Some(service_id),
                    Some(request_id),
                    &e,
                );
                Status::internal("서비스 설정을 저장할 수 없습니다.")
            }
        })?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(UpdateServiceConfigurationResponse {
            configuration_revision: new_revision,
        }))
    }
}
