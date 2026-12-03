//! 운영 권한으로 문서 수집 결과와 변경된 OpenAPI 명세를 조회한다.

use crate::database::Database;
use crate::rpc::apidoc_history::{
    FetchResult, ObserveRequest, RevisionList, RevisionRequest, RevisionSummary, SourceRequest,
    SourceStatus, SpecRevision, api_doc_history_server::ApiDocHistory,
};
use crate::security_support::{bearer_hash, require_global};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection, Postgres, Transaction};
use tonic::{Request, Response, Status};

const SPEC_LIMIT: usize = 2 * 1024 * 1024;
const HISTORY_LIMIT: i64 = 20;

pub(crate) struct ApiDocHistoryHandler {
    db: Database,
}

impl ApiDocHistoryHandler {
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }

    async fn authorize<T>(
        &self,
        request: &Request<T>,
    ) -> Result<Transaction<'static, Postgres>, Status> {
        let hash = bearer_hash(request.metadata())?;
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        require_global(&mut tx, &hash, "core.ops.read").await?;
        Ok(tx)
    }
}

fn db_error(error: sqlx::Error) -> Status {
    crate::telemetry::log_db_error("api_docs.history", None, None, &error);
    Status::internal("API 명세 기록을 처리할 수 없습니다.")
}

fn source_code(code: &str) -> Result<&str, Status> {
    if code.len() > 64
        || !code.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        || !code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    {
        return Err(Status::invalid_argument(
            "올바른 API 명세 출처 코드가 필요합니다.",
        ));
    }
    Ok(code)
}

fn document_hash(raw: &[u8]) -> Result<[u8; 32], Status> {
    if raw.len() > SPEC_LIMIT {
        return Err(Status::resource_exhausted("API 명세는 최대 2 MiB입니다."));
    }
    let mut doc: Value = serde_json::from_slice(raw)
        .map_err(|_| Status::invalid_argument("API 명세가 올바른 JSON이 아닙니다."))?;
    if !doc
        .get("openapi")
        .and_then(Value::as_str)
        .is_some_and(|v| v.starts_with("3."))
        || !doc.get("paths").is_some_and(Value::is_object)
    {
        return Err(Status::invalid_argument("OpenAPI 3 명세가 필요합니다."));
    }
    if let Some(servers) = doc.get_mut("servers").and_then(Value::as_array_mut) {
        for server in servers {
            if let Some(fields) = server.as_object_mut() {
                // Springdoc이 요청한 호스트로 생성한 URL만 비교에서 뺀다.
                if fields.len() == 2
                    && fields.get("description").and_then(Value::as_str)
                        == Some("Generated server url")
                    && fields.get("url").is_some_and(Value::is_string)
                {
                    fields.remove("url");
                }
            }
        }
    }
    doc.sort_all_objects();
    let canonical = serde_json::to_vec(&doc)
        .map_err(|_| Status::invalid_argument("API 명세를 정규화할 수 없습니다."))?;
    Ok(Sha256::digest(canonical).into())
}

#[derive(FromRow)]
struct SourceRow {
    registry_status: String,
    active_ports: Vec<i32>,
    last_port_report_at: Option<i64>,
    last_fetch_at: Option<i64>,
    last_fetch_result: i16,
    latest_revision: Option<i64>,
}

async fn status(db: &mut PgConnection, code: &str) -> Result<SourceStatus, Status> {
    let row: SourceRow = sqlx::query_as(
        "SELECT CASE WHEN $1='sbe' THEN 'CORE' ELSE COALESCE(s.status::text,'UNREGISTERED') END AS registry_status,
            ARRAY(SELECT DISTINCT p.port FROM service_port_leases l
              JOIN service_accounts a ON a.id=l.account_id AND a.service_id=l.service_id
                  AND a.status='ACTIVE' AND a.credential_revision=l.credential_revision
              JOIN service_instance_ports p ON p.lease_id=l.id
              WHERE s.status='ACTIVE' AND l.service_id=s.id AND l.lifecycle_revision=s.lifecycle_revision
                AND l.expires_at > statement_timestamp()
                AND EXISTS (SELECT FROM service_account_permissions g
                      JOIN permissions n ON n.id=g.permission_id
                      WHERE g.service_account_id=a.id AND n.code='service-account.ports.report'
                        AND n.service_id IS NULL AND n.is_active AND n.is_system)
              ORDER BY p.port) AS active_ports,
            floor(extract(epoch FROM p.reported_at))::bigint AS last_port_report_at,
            floor(extract(epoch FROM d.last_fetch_at))::bigint AS last_fetch_at,
            COALESCE(d.last_fetch_result,0)::smallint AS last_fetch_result,
            NULLIF(d.latest_revision,0) AS latest_revision
         FROM (SELECT $1::text AS code) x
         LEFT JOIN services s ON s.code=x.code AND x.code<>'sbe'
         LEFT JOIN api_doc_port_reports p ON p.service_id=s.id
         LEFT JOIN api_doc_sources d ON d.source_code=x.code",
    ).bind(code).fetch_one(db).await.map_err(db_error)?;
    Ok(SourceStatus {
        registry_status: row.registry_status,
        active_ports: row.active_ports,
        last_port_report_at: row.last_port_report_at,
        last_fetch_at: row.last_fetch_at,
        last_fetch_result: i32::from(row.last_fetch_result),
        latest_revision: row.latest_revision,
    })
}

#[tonic::async_trait]
impl ApiDocHistory for ApiDocHistoryHandler {
    async fn observe(
        &self,
        request: Request<ObserveRequest>,
    ) -> Result<Response<SourceStatus>, Status> {
        let mut tx = self.authorize(&request).await?;
        let input = request.into_inner();
        let code = source_code(&input.source_code)?;
        let result = FetchResult::try_from(input.result)
            .ok()
            .filter(|result| *result != FetchResult::Unspecified)
            .ok_or_else(|| Status::invalid_argument("API 명세 조회 결과가 필요합니다."))?;
        let observed_hash = if result == FetchResult::Ok {
            Some(document_hash(&input.document_json)?)
        } else if input.document_json.is_empty() {
            None
        } else {
            return Err(Status::invalid_argument(
                "실패한 응답의 명세는 기록할 수 없습니다.",
            ));
        };

        sqlx::query("INSERT INTO api_doc_sources(source_code) VALUES ($1) ON CONFLICT DO NOTHING")
            .bind(code)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        let mut revision: i64 = sqlx::query_scalar(
            "SELECT latest_revision FROM api_doc_sources WHERE source_code=$1 FOR UPDATE",
        )
        .bind(code)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        if let Some(hash) = observed_hash {
            let previous: Option<Vec<u8>> = sqlx::query_scalar(
                "SELECT document_hash FROM api_doc_revisions WHERE source_code=$1 AND revision=$2",
            )
            .bind(code)
            .bind(revision)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
            if previous.as_deref() != Some(hash.as_slice()) {
                revision = revision.checked_add(1).ok_or_else(|| {
                    Status::resource_exhausted("API 명세 리비전 수가 한도를 초과했습니다.")
                })?;
                sqlx::query(
                    "INSERT INTO api_doc_revisions(source_code,revision,document_hash,document_json)
                     VALUES ($1,$2,$3,$4)"
                ).bind(code).bind(revision).bind(hash.as_slice()).bind(&input.document_json)
                    .execute(&mut *tx).await.map_err(db_error)?;
                sqlx::query(
                    "DELETE FROM api_doc_revisions WHERE source_code=$1 AND revision <= $2",
                )
                .bind(code)
                .bind(revision - HISTORY_LIMIT)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            }
        }
        sqlx::query("UPDATE api_doc_sources SET latest_revision=$2,last_fetch_at=clock_timestamp(),last_fetch_result=$3 WHERE source_code=$1")
            .bind(code).bind(revision).bind(input.result as i16).execute(&mut *tx).await.map_err(db_error)?;
        let output = status(&mut tx, code).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(output))
    }

    async fn get_status(
        &self,
        request: Request<SourceRequest>,
    ) -> Result<Response<SourceStatus>, Status> {
        let mut tx = self.authorize(&request).await?;
        let output = status(&mut tx, source_code(&request.get_ref().source_code)?).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(output))
    }

    async fn list_revisions(
        &self,
        request: Request<SourceRequest>,
    ) -> Result<Response<RevisionList>, Status> {
        let mut tx = self.authorize(&request).await?;
        let rows: Vec<(i64, i64, String)> = sqlx::query_as(
            "SELECT revision,floor(extract(epoch FROM recorded_at))::bigint,encode(document_hash,'hex')
             FROM api_doc_revisions WHERE source_code=$1 ORDER BY revision DESC LIMIT $2"
        ).bind(source_code(&request.get_ref().source_code)?).bind(HISTORY_LIMIT)
            .fetch_all(&mut *tx).await.map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(RevisionList {
            items: rows
                .into_iter()
                .map(|(revision, recorded_at, sha256)| RevisionSummary {
                    revision,
                    recorded_at,
                    sha256,
                })
                .collect(),
        }))
    }

    async fn get_revision(
        &self,
        request: Request<RevisionRequest>,
    ) -> Result<Response<SpecRevision>, Status> {
        let mut tx = self.authorize(&request).await?;
        let input = request.get_ref();
        if input.revision <= 0 {
            return Err(Status::invalid_argument(
                "API 명세 리비전은 양수여야 합니다.",
            ));
        }
        let (recorded_at, sha256, document_json): (i64, String, Vec<u8>) = sqlx::query_as(
            "SELECT floor(extract(epoch FROM recorded_at))::bigint,encode(document_hash,'hex'),document_json
             FROM api_doc_revisions WHERE source_code=$1 AND revision=$2"
        ).bind(source_code(&input.source_code)?).bind(input.revision)
            .fetch_optional(&mut *tx).await.map_err(db_error)?
            .ok_or_else(|| Status::not_found("API 명세 리비전을 찾을 수 없습니다."))?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(SpecRevision {
            entry: Some(RevisionSummary {
                revision: input.revision,
                recorded_at,
                sha256,
            }),
            document_json,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::ports::{ReportPortsRequest, ServicePort, service_ports_server::ServicePorts};
    use crate::service_ports::PortRegistry;
    use sqlx::PgPool;
    use tonic::Code;

    #[test]
    fn springdoc_generated_origin_and_key_order_do_not_change_revision() {
        let a = br#"{"openapi":"3.1.0","paths":{},"servers":[{"url":"http://example.test/a","description":"Generated server url"}]}"#;
        let b = br#"{"servers":[{"description":"Generated server url","url":"http://example.test/b"}],"paths":{},"openapi":"3.1.0"}"#;
        assert_eq!(document_hash(a).unwrap(), document_hash(b).unwrap());
        let c = br#"{"openapi":"3.1.0","paths":{},"servers":[{"url":"http://example.test/a"}]}"#;
        let d = br#"{"openapi":"3.1.0","paths":{},"servers":[{"url":"http://example.test/b"}]}"#;
        assert_ne!(document_hash(c).unwrap(), document_hash(d).unwrap());
        let changed = br#"{"openapi":"3.1.0","paths":{"/new":{"get":{}}}}"#;
        assert_ne!(document_hash(a).unwrap(), document_hash(changed).unwrap());
    }

    fn authorized<T>(input: T, token: &str) -> Request<T> {
        let mut request = Request::new(input);
        request
            .metadata_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
        request
    }

    /// 포트 보고, 문서 관측 및 이력의 상태가 독립적으로 유지되는지 확인한다.
    #[sqlx::test(migrations = "./migrations")]
    async fn reports_expire_without_losing_status_or_document_history(
        pool: PgPool,
    ) -> anyhow::Result<()> {
        sqlx::raw_sql(include_str!("operations/fixtures/ops.sql"))
            .execute(&pool)
            .await?;
        sqlx::query(
            "INSERT INTO service_account_permissions(service_account_id, permission_id)
             SELECT 91,id FROM permissions WHERE code='service-account.ports.report'",
        )
        .execute(&pool)
        .await?;
        let db = Database::from_pool(pool.clone());
        let ports = PortRegistry::new(db.clone());
        let handler = ApiDocHistoryHandler::new(db);
        let source = |token| {
            authorized(
                SourceRequest {
                    source_code: "ops-base".into(),
                },
                token,
            )
        };

        assert_eq!(
            handler
                .get_status(source("auditor-test"))
                .await
                .unwrap_err()
                .code(),
            Code::PermissionDenied
        );
        let initial = handler.get_status(source("ops-test")).await?.into_inner();
        assert_eq!(initial.registry_status, "ACTIVE");
        assert!(initial.active_ports.is_empty());
        assert_eq!(initial.last_fetch_result, FetchResult::Unspecified as i32);
        assert_eq!(initial.last_port_report_at, None);

        ports
            .report_ports(authorized(
                ReportPortsRequest {
                    instance_id: "openapi-test".into(),
                    ports: vec![ServicePort {
                        protocol: "https".into(),
                        port: 8448,
                    }],
                },
                "ops-base",
            ))
            .await?;
        let reported = handler.get_status(source("ops-test")).await?.into_inner();
        assert_eq!(reported.active_ports, [8448]);
        assert!(reported.last_port_report_at.is_some());

        let document = br#"{"openapi":"3.1.0","paths":{},"servers":[{"description":"Generated server url","url":"https://example.test"}]}"#;
        let repeat = br#"{"servers":[{"url":"https://docs.example.test","description":"Generated server url"}],"paths":{},"openapi":"3.1.0"}"#;
        let changed = br#"{"openapi":"3.1.0","paths":{"/api/example/ping":{"get":{}}}}"#;
        let observation = |result: FetchResult, raw: &[u8]| {
            authorized(
                ObserveRequest {
                    source_code: "ops-base".into(),
                    result: result as i32,
                    document_json: raw.to_vec(),
                },
                "ops-test",
            )
        };
        for (raw, revision) in [
            (document.as_slice(), 1),
            (repeat.as_slice(), 1),
            (changed.as_slice(), 2),
        ] {
            let observed = handler
                .observe(observation(FetchResult::Ok, raw))
                .await?
                .into_inner();
            assert_eq!(observed.latest_revision, Some(revision));
            assert!(observed.last_fetch_at.is_some());
        }
        let unavailable = handler
            .observe(observation(FetchResult::Unreachable, &[]))
            .await?
            .into_inner();
        assert_eq!(
            unavailable.last_fetch_result,
            FetchResult::Unreachable as i32
        );
        assert_eq!(unavailable.latest_revision, Some(2));

        sqlx::query("DELETE FROM service_port_leases WHERE service_id=91")
            .execute(&pool)
            .await?;
        let expired = handler.get_status(source("ops-test")).await?.into_inner();
        assert!(expired.active_ports.is_empty());
        assert_eq!(expired.last_port_report_at, reported.last_port_report_at);
        let history = handler
            .list_revisions(source("ops-test"))
            .await?
            .into_inner();
        assert_eq!(
            history
                .items
                .iter()
                .map(|item| item.revision)
                .collect::<Vec<_>>(),
            [2, 1]
        );
        let version = handler
            .get_revision(authorized(
                RevisionRequest {
                    source_code: "ops-base".into(),
                    revision: 1,
                },
                "ops-test",
            ))
            .await?
            .into_inner();
        assert_eq!(version.document_json, document);
        Ok(())
    }
}
