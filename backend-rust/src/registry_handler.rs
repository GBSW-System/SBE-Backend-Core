use crate::database::{ConfigRestoreError, ConfigUpdateError};
use crate::database::ConfigurationAction;
use crate::database::{Database, ReadQuery, ReadResult};
use crate::registry::{RestoreServiceConfigurationRequest, GetServiceConfigurationAtRevisionRequest, GetServiceConfigurationRequest, GetServiceConfigurationResponse, ListServiceConfigurationRevisionsRequest, ListServiceConfigurationRevisionsResponse, RestoreServiceConfigurationResponse};
use crate::registry::{
    UpdateServiceConfigurationRequest, UpdateServiceConfigurationResponse,
    update_service_configuration_request::Change,
};
use std::collections::HashSet;
use std::fmt::format;
use tonic::metadata::MetadataMap;
use tonic::{Request, Response, Status};
use crate::registry::service_registry_server::ServiceRegistry;

// 현재 파일에 남아 있는 타입이다.
// 사용자와 권한을 조회하므로, 이 구조체를 참조하지 않는다.
#[derive(Clone)]
pub(crate) struct AuthenticatedUser {
    pub(crate) user_id: i64,
    pub(crate) editable_service_ids: HashSet<i64>,
}

pub struct RegistryHandler {
    // 이 핸들러가 사용할 공용 DB 풀의 핸들이다.
    db: Database,
}

impl RegistryHandler {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    async fn read_configuration(
        &self,
        metadata: &MetadataMap,
        service_id: i64,
        revision: Option<i64>,
    ) -> Result<Response<GetServiceConfigurationResponse>, Status> {
        let request_id = crate::telemetry::request_id(metadata);

        // 현재 설정과 이력 모두 해당 서비스의 읽기 권한이 필요하다.
        // 권한을 먼저 확인해야 다른 서비스의 이력 존재 여부도 노출되지 않는다.
        self.require_configuration_access(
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

        let result = self.db.read(query).await.map_err(|e| {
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
            _ => return Err(Status::internal("조회 결과 타입이 올바르지 않습니다.")),
        };

        Ok(Response::new(GetServiceConfigurationResponse {
            // SQL NULL이면 필드를 생략하고, JSON null이면 문자열 "null"을 보낸다.
            configuration_json: row.configuration.map(|v| v.to_string()),
            configuration_revision: row.configuration_revision,
        }))
    }
    async fn require_configuration_access(
        &self,
        metadata: &MetadataMap,
        service_id: i64,
        action: ConfigurationAction,
        request_id: uuid::Uuid,
    ) -> Result<i64, Status> {
        // Java가 보낸 "authorization: Bearer <세션 토큰>" 에서 토큰을 꺼낸다.
        let token_hash = crate::security_support::bearer_hash(metadata)?;

        if service_id <= 0 {
            return Err(Status::invalid_argument("service_id는 양수여야 합니다."));
        }

        let (user_id, allowed) = self
            .db
            .configuration_access(&token_hash, service_id, action)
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

        Ok(user_id)
    }
}

// .proto로부터 생성된 ServiceRegistry 트레이트의 메서드를 구현한다.
#[tonic::async_trait]
impl ServiceRegistry for RegistryHandler {
    async fn get_service_configuration(
        &self,
        request: Request<GetServiceConfigurationRequest>,
    ) -> Result<Response<GetServiceConfigurationResponse>, Status> {
        // 기존 RPC는 리비전을 지정하지 안으므로 현재 설정을 조회한다.
        self.read_configuration(request.metadata(), request.get_ref().service_id, None)
            .await
    }

    async fn get_service_configuration_at_revision(
        &self,
        request: Request<GetServiceConfigurationAtRevisionRequest>,
    ) -> Result<Response<GetServiceConfigurationResponse>, Status> {
        // 본문에서 서비스 ID와 리비전을 빌려 읽고, 헤더는 권한 검사에 넘긴다.
        let input = request.get_ref();
        self.read_configuration(request.metadata(), input.service_id, Some(input.revision))
            .await
    }

    async fn list_service_configuration_revisions(
        &self,
        request: Request<ListServiceConfigurationRevisionsRequest>,
    ) -> Result<Response<ListServiceConfigurationRevisionsResponse>, Status> {
        let req_id = crate::telemetry::request_id(request.metadata());
        let input = request.get_ref();

        // 리비전 번호 목록도 해당 서비스의 설정 읽기 권한이 필요하다.
        self.require_configuration_access(
            request.metadata(),
            input.service_id,
            ConfigurationAction::Read,
            req_id,
        )
        .await?;

        // 첫 페이지(None)는 허용하고, 직접 보낸 0과 음수는 거절한다.
        if input.before_revision.is_some_and(|rev| rev <= 0) {
            return Err(Status::invalid_argument("before_revision은 1 이상이어야 합니디."));
        }

        let page = self.db
            .list_configuration_revisions(input.service_id, input.before_revision)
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
        Ok(Response::new(ListServiceConfigurationRevisionsResponse {
            revisions: page.revisions,
            next_before_revision: page.next_before_revision,
        }))
    }

    async fn restore_service_configuration(
        &self,
        request: Request<RestoreServiceConfigurationRequest>,
    ) -> Result<Response<RestoreServiceConfigurationResponse>, Status> {
        let req_id = crate::telemetry::request_id(request.metadata());
        let input = request.get_ref();
        let service_id = input.service_id;

        // 쓰기 권한을 확인하고, 인증된 세션의 사용자 ID를 작업자로 받는다.
        let actor = self
            .require_configuration_access(
                request.metadata(),
                service_id,
                ConfigurationAction::Write,
                req_id,
            )
            .await?;

        let expected = input.expected_revision
            .filter(|r| *r >= 0)
            .ok_or_else(|| {
                Status::invalid_argument("expected_revision은 필수이며 0 이상이어야 합니다.")
            })?;

        if input.source_revision <= 0 {
            return Err(Status::invalid_argument("source_revision은 1 이상이어야 합니다."));
        }

        let revision = self.db
            .restore_service_configuration(service_id, expected, input.source_revision, actor)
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

                ConfigRestoreError::Database(err) if err.as_database_error().and_then(|error| error.constraint()) == Some("chk_service_config_schema") => Status::invalid_argument("서비스 설정 스키마와 일치하지 않습니다."),
                ConfigRestoreError::Database(err) => {
                    // DB 오류는 같은 요청 ID로 서버 로그에서 추적할 수 있다.
                    crate::telemetry::log_db_error(
                        "configuration.restore", Some(service_id), Some(req_id), &err,
                    );

                    Status::internal("서비스 설정을 복원할 수 없습니다.")
                }
            })?;

        Ok(Response::new(RestoreServiceConfigurationResponse {
            configuration_revision: revision,
        }))
    }

    async fn update_service_configuration(
        &self,
        request: Request<UpdateServiceConfigurationRequest>,
    ) -> Result<Response<UpdateServiceConfigurationResponse>, Status> {
        let request_id = crate::telemetry::request_id(request.metadata());
        let service_id = request.get_ref().service_id;

        // 수정에는 같은 서비스의 write 권한이 필요하다.
        // 반환된 user_id는 아래 DB 저장 호출에서 changed_by로 사용한다.
        let user_id = self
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

        let new_revision = self
            .db
            .update_service_configuration(
                service_id,
                excepted_revision,
                configuration.as_ref(), // Option<Value>를 Option<&Value>로 빌려온다.
                user_id,                // 검증된 세션에서 얻은 변경자 ID
            )
            .await
            .map_err(|e| match e {
                ConfigUpdateError::NotFound(_) => Status::not_found("서비스를 찾을 수 없습니다."),
                ConfigUpdateError::RevisionConflict { expected, current } => {
                    Status::aborted(format!(
                        "설정이 이미 변경되었습니다. 요청 리비전 {expected}, 현재 리비전 {current}"
                    ))
                }
                ConfigUpdateError::Database(e) if e.as_database_error().and_then(|error| error.constraint()) == Some("chk_service_config_schema") => Status::invalid_argument("서비스 설정 스키마와 일치하지 않습니다."),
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
        Ok(Response::new(UpdateServiceConfigurationResponse {
            configuration_revision: new_revision,
        }))
    }
}
