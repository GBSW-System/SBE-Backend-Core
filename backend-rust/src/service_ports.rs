//! 서비스 계정의 포트 임대를 갱신·철회하고 유효한 인스턴스와 코어 포트를 조회한다.

use crate::database::Database;
use crate::rpc::ports::{
    InstancePorts, ListPortsRequest, PortInventory, PortLease, ReportPortsRequest, ServicePort,
    service_ports_server::ServicePorts,
};
use crate::school_services::{ServiceCredential, require_service, require_service_account};
use crate::security_support::{bearer_hash, require_global};
use sqlx::{FromRow, PgConnection};
use std::collections::HashSet;
use tonic::{Request, Response, Status};

const PAGE_SIZE: usize = 20;
const LEASE_SECONDS: i32 = 90;

/// 호출자 인증과 포트 임대 관리를 같은 DB 트랜잭션 안에서 처리하는 gRPC 서비스다.
pub(crate) struct PortRegistry {
    db: Database,
}

impl PortRegistry {
    /// 포트 임대와 서비스 자격을 조회할 공유 DB 핸들을 연결한다.
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }
}

/// 서버 로그에 DB 오류를 분류해 기록하고 클라이언트에는 공통 내부 오류를 반환한다.
fn db_error(error: sqlx::Error) -> Status {
    crate::telemetry::log_db_error("service.ports", None, None, &error);
    Status::internal("서비스 포트를 처리할 수 없습니다.")
}

/// 인스턴스 이름과 최대 16개의 포트 항목을 확인한다. 지원하지 않는 프로토콜, 범위 밖 번호, 중복 조합은 거부한다.
fn validate(input: &ReportPortsRequest) -> Result<(), Status> {
    let id = input.instance_id.as_bytes();
    if id.len() > 64
        || !id.first().is_some_and(u8::is_ascii_alphanumeric)
        || !id
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
    {
        return Err(Status::invalid_argument("올바른 인스턴스 ID가 필요합니다."));
    }

    let mut seen = HashSet::new();
    if input.ports.len() > 16
        || input.ports.iter().any(|port| {
            !matches!(
                port.protocol.as_str(),
                "http" | "https" | "grpc" | "grpcs" | "postgresql" | "redis" | "tcp" | "udp"
            ) || !(1..=65535).contains(&port.port)
                || !seen.insert((&port.protocol, port.port))
        })
    {
        return Err(Status::invalid_argument(
            "포트 이름, 번호 또는 중복 항목을 확인하세요.",
        ));
    }
    Ok(())
}

/// 임대 행을 잠그고 철회한 뒤 만료 시각 0을 반환한다. 다른 계정의 살아 있는 임대는 철회할 수 없다.
async fn withdraw(
    db: &mut PgConnection,
    actor: &ServiceCredential,
    instance: &str,
) -> Result<PortLease, Status> {
    let owner: Option<(i64, bool)> = sqlx::query_as(
        "SELECT account_id, expires_at > clock_timestamp() FROM service_port_leases
         WHERE service_id=$1 AND instance_id=$2 FOR UPDATE",
    )
    .bind(actor.service_id)
    .bind(instance)
    .fetch_optional(&mut *db)
    .await
    .map_err(db_error)?;
    if let Some((account_id, live)) = owner {
        if live && account_id != actor.account_id {
            return Err(occupied());
        }
        sqlx::query("DELETE FROM service_port_leases WHERE service_id=$1 AND instance_id=$2")
            .bind(actor.service_id)
            .bind(instance)
            .execute(db)
            .await
            .map_err(db_error)?;
    }
    Ok(PortLease { expires_at: 0 })
}

/// 다른 서비스 계정이 해당 인스턴스를 사용 중일 때 보낼 충돌 상태를 만든다.
fn occupied() -> Status {
    Status::already_exists("다른 서비스 계정이 이 인스턴스 ID를 사용 중입니다.")
}

/// 같은 계정이 보고했거나 이전 임대가 만료됐을 때만 인스턴스의 포트 목록을 교체하고 새 만료 시각을 반환한다.
async fn renew(
    db: &mut PgConnection,
    actor: &ServiceCredential,
    input: &ReportPortsRequest,
) -> Result<PortLease, Status> {
    let (id, expires_at): (i64, i64) = sqlx::query_as(
        "INSERT INTO service_port_leases
             (service_id, instance_id, account_id, credential_revision, lifecycle_revision, expires_at)
         VALUES ($1, $2, $3, $4, $5, clock_timestamp() + $6 * interval '1 second')
         ON CONFLICT (service_id, instance_id) DO UPDATE
         SET account_id = EXCLUDED.account_id,
             credential_revision = EXCLUDED.credential_revision,
             lifecycle_revision = EXCLUDED.lifecycle_revision,
             expires_at = clock_timestamp() + $6 * interval '1 second'
         WHERE service_port_leases.account_id = EXCLUDED.account_id
            OR service_port_leases.expires_at <= clock_timestamp()
         RETURNING id, floor(extract(epoch FROM expires_at))::bigint",
    )
    .bind(actor.service_id)
    .bind(&input.instance_id)
    .bind(actor.account_id)
    .bind(actor.credential_revision)
    .bind(actor.lifecycle_revision)
    .bind(LEASE_SECONDS)
    .fetch_optional(&mut *db)
    .await
    .map_err(db_error)?
    .ok_or_else(occupied)?;
    // 이번 보고가 포트 전체 목록이므로 기존 항목을 지우고 같은 트랜잭션에서 새 항목으로 교체한다.
    sqlx::query("DELETE FROM service_instance_ports WHERE lease_id=$1")
        .bind(id)
        .execute(&mut *db)
        .await
        .map_err(db_error)?;
    let (protocols, ports): (Vec<_>, Vec<_>) = input
        .ports
        .iter()
        .map(|p| (p.protocol.as_str(), p.port))
        .unzip();
    sqlx::query(
        "INSERT INTO service_instance_ports(lease_id, protocol, port)
         SELECT $1, protocol, port FROM unnest($2::text[], $3::integer[]) AS r(protocol, port)",
    )
    .bind(id)
    .bind(protocols)
    .bind(ports)
    .execute(db)
    .await
    .map_err(db_error)?;
    Ok(PortLease { expires_at })
}

/// 목록 쿼리가 반환한 인스턴스 정보와 같은 순서로 집계한 프로토콜·포트 배열이다.
#[derive(FromRow)]
struct InstanceRow {
    id: i64,
    service_id: i64,
    service_code: String,
    instance_id: String,
    expires_at: i64,
    protocols: Vec<String>,
    ports: Vec<i32>,
}

impl From<InstanceRow> for InstancePorts {
    /// 쿼리 결과의 두 배열을 항목별로 짝지어 gRPC 인스턴스 응답을 만든다.
    fn from(row: InstanceRow) -> Self {
        let ports = row
            .protocols
            .into_iter()
            .zip(row.ports)
            .map(|(protocol, port)| ServicePort { protocol, port })
            .collect();
        Self {
            service_id: row.service_id,
            service_code: row.service_code,
            instance_id: row.instance_id,
            ports,
            expires_at: row.expires_at,
        }
    }
}

#[tonic::async_trait]
impl ServicePorts for PortRegistry {
    /// 서비스 계정의 ports.report 권한을 확인한 후 임대를 90초 갱신한다. 빈 목록이면 해당 인스턴스의 임대를 철회한다.
    async fn report_ports(
        &self,
        request: Request<ReportPortsRequest>,
    ) -> Result<Response<PortLease>, Status> {
        let hash = bearer_hash(request.metadata())?;
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        let actor = require_service_account(&mut tx, &hash, "ports.report").await?;
        let input = request.into_inner();
        validate(&input)?;
        // 서비스별 임대 수와 교체를 원자적으로 계산한다.
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('port-lease:' || $1::bigint::text, 0))",
        )
        .bind(actor.service_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        sqlx::query("DELETE FROM service_port_leases l WHERE l.service_id=$1 AND
            (l.expires_at <= clock_timestamp() OR l.lifecycle_revision <> $2 OR NOT EXISTS (
             SELECT 1 FROM service_accounts a JOIN service_account_permissions g ON g.service_account_id=a.id
             JOIN permissions p ON p.id=g.permission_id AND p.code='service-account.ports.report'
                 AND p.is_system AND p.is_active AND p.service_id IS NULL
             WHERE a.id=l.account_id AND a.status='ACTIVE'
                AND a.credential_revision=l.credential_revision))")
            .bind(actor.service_id).bind(actor.lifecycle_revision).execute(&mut *tx).await.map_err(db_error)?;
        if !input.ports.is_empty() {
            let others: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM service_port_leases WHERE service_id=$1 AND instance_id<>$2",
            )
            .bind(actor.service_id)
            .bind(&input.instance_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
            if others >= 64 {
                return Err(Status::resource_exhausted(
                    "서비스당 최대 64개 인스턴스를 등록할 수 있습니다.",
                ));
            }
        }
        let lease = if input.ports.is_empty() {
            withdraw(&mut tx, &actor, &input.instance_id).await?
        } else {
            renew(&mut tx, &actor, &input).await?
        };
        // 사라진 인스턴스는 조회 시 즉시 제외하고, 다음 보고에서 작은 단위로 정리한다.
        sqlx::query(
            "DELETE FROM service_port_leases WHERE id IN (
                 SELECT id FROM service_port_leases WHERE expires_at <= statement_timestamp()
                 ORDER BY expires_at LIMIT 32 FOR UPDATE SKIP LOCKED
             )",
        )
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(lease))
    }

    /// 호출자가 서비스 계정인지 관리자인지에 맞춰 권한을 검사한 뒤 실제 gRPC·DB 포트와 한 페이지의 유효한 임대를 반환한다.
    async fn list_ports(
        &self,
        request: Request<ListPortsRequest>,
    ) -> Result<Response<PortInventory>, Status> {
        let hash = bearer_hash(request.metadata())?;
        use tonic::transport::server::{TcpConnectInfo, TlsConnectInfo};
        let secure = request
            .extensions()
            .get::<TlsConnectInfo<TcpConnectInfo>>()
            .is_some();
        let grpc = request.local_addr().map(|addr| addr.port());
        let input = request.into_inner();
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        if input.service_caller {
            require_service(&mut tx, &hash, "ports.read").await?;
        } else {
            require_global(&mut tx, &hash, "core.ops.read").await?;
        }
        if input.after_id.is_some_and(|cursor| cursor <= 0) {
            return Err(Status::invalid_argument("조회 커서는 양수여야 합니다."));
        }
        let mut rows: Vec<InstanceRow> = sqlx::query_as(include_str!("service_ports/list.sql"))
            .bind(input.after_id.unwrap_or(0))
            .bind(PAGE_SIZE as i64 + 1)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error)?;
        let next_after_id = (rows.len() > PAGE_SIZE).then(|| rows[PAGE_SIZE - 1].id);
        rows.truncate(PAGE_SIZE);
        tx.commit().await.map_err(db_error)?;

        // 동적 포트(0)로 기동해도 요청을 수신한 실제 gRPC 포트를 반환한다.
        let grpc_port =
            grpc.ok_or_else(|| Status::unavailable("gRPC 수신 포트를 확인할 수 없습니다."))?;
        // SQLx의 접속 대상은 Docker 매핑 포트 또는 PostgreSQL 소켓 이름의 포트 번호이다.
        let core_ports = vec![
            ServicePort {
                protocol: if secure { "grpcs" } else { "grpc" }.into(),
                port: i32::from(grpc_port),
            },
            ServicePort {
                protocol: "postgresql".into(),
                port: i32::from(self.db.pool().connect_options().get_port()),
            },
        ];
        Ok(Response::new(PortInventory {
            core_ports,
            instances: rows.into_iter().map(Into::into).collect(),
            next_after_id,
        }))
    }
}

#[cfg(test)]
mod tests;
