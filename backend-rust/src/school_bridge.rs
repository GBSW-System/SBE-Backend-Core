//! 서브 백엔드가 승인된 학급의 명단을 동기화하거나 사용자의 위임으로 학사 정보를 조회하는 gRPC 진입점이다.

use crate::rpc::bridge::school_bridge_server as bridge_rpc_impl;
use crate::{
    database::Database,
    rpc::bridge::*,
    school_services::require_service,
    security_support::{bearer_hash, require_global},
    telemetry,
};
use bridge_rpc_impl::SchoolBridge as BridgeApi;
use sqlx::{PgConnection, Postgres, Transaction};
use time::OffsetDateTime;
use tonic::{Request, Response, Status};
use uuid::Uuid;

pub(crate) mod delegation;
mod directory;
mod roster;

/// 학급 열람 승인, 명단 동기화, 사용자 위임 요청을 PostgreSQL 트랜잭션으로 처리한다.
pub(crate) struct SchoolBridge {
    db: Database,
}
impl SchoolBridge {
    /// 코어의 DB 풀을 공유하는 학교 연동 핸들러를 만든다.
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }
    /// 권한 검사와 데이터 접근, 감사 기록에 함께 사용할 트랜잭션을 시작한다.
    async fn begin(&self) -> Result<Transaction<'_, Postgres>, Status> {
        self.db.pool().begin().await.map_err(db_error)
    }
}

/// SQLx 오류의 세부 정보는 서버 로그에 기록하고 호출자에게는 연동 실패 상태를 반환한다.
fn db_error(e: sqlx::Error) -> Status {
    telemetry::log_db_error("school.bridge", None, None, &e);
    Status::internal("학교 서비스 연동 요청을 처리할 수 없습니다.")
}

/// 요청 ID와 사용자·서비스·대상을 기록한다. 학급 승인 변경은 관리 이력으로, 위임 동작은 접근 이력으로 분류한다.
async fn audit(
    db: &mut PgConnection,
    request: Uuid,
    actor: i64,
    service: i64,
    action: &str,
    resource: &str,
    id: Option<i64>,
) -> Result<(), Status> {
    sqlx::query("INSERT INTO audit_logs(request_id,actor_type,actor_user_id,service_id,event_type,action,resource_type,resource_id,result)
        VALUES($1,'USER',$2,$3,$7::audit_logs_event_type,$4,$5,$6,'SUCCESS')")
        .bind(request.to_string()).bind(actor).bind(service).bind(action).bind(resource).bind(id.map(|n|n.to_string())).bind(if action.starts_with("roster.scope_") {"ADMINISTRATIVE"} else {"ACCESS"})
        .execute(db).await.map_err(db_error)?;
    Ok(())
}

/// 토큰 해시로 명단에 접근한 서비스 계정을 찾아 어떤 스냅샷을 사용했는지 기록한다.
async fn audit_service_read(
    db: &mut PgConnection,
    rid: Uuid,
    hash: &[u8; 32],
    action: &str,
    id: &str,
) -> Result<(), Status> {
    sqlx::query("INSERT INTO audit_logs(request_id,service_id,actor_type,actor_service_account_id,event_type,action,resource_type,resource_id,result)
        SELECT $1,service_id,'SERVICE',id,'ACCESS',$3,CASE WHEN $3='roster.delegated_read' THEN 'school_class' WHEN $3 LIKE 'directory.%' THEN 'directory_selection' ELSE 'roster_snapshot' END,$4,'SUCCESS' FROM service_accounts WHERE token_hash=$2")
        .bind(rid.to_string()).bind(hash.as_slice()).bind(action).bind(id).execute(db).await.map_err(db_error)?;
    Ok(())
}

#[tonic::async_trait]
impl BridgeApi for SchoolBridge {
    /// 학사 관리자가 서비스에 승인한 학급 ID를 커서 이후부터 최대 100개씩 읽고 현재 승인 버전을 함께 반환한다.
    async fn list_roster_scopes(
        &self,
        request: Request<ScopeListRequest>,
    ) -> Result<Response<ScopeList>, Status> {
        let hash = bearer_hash(request.metadata())?;
        let r = request.into_inner();
        let mut tx = self.begin().await?;
        require_global(&mut tx, &hash, "core.academics.manage").await?;
        if r.after_class_id < 0 {
            return Err(Status::invalid_argument("학급 커서는 0 이상이어야 합니다."));
        }
        let revision = roster::grant_revision(&mut tx, r.service_id, false).await?;
        let mut class_ids:Vec<i64>=sqlx::query_scalar("SELECT class_id FROM service_roster_scopes WHERE service_id=$1 AND class_id>$2 ORDER BY class_id LIMIT 101")
        .bind(r.service_id).bind(r.after_class_id).fetch_all(&mut *tx).await.map_err(db_error)?;
        let has_more = class_ids.len() > 100;
        class_ids.truncate(100);
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(ScopeList {
            revision,
            class_ids,
            has_more,
        }))
    }
    /// 학사 관리 권한과 요청의 예상 버전을 확인해 학급 승인을 추가하거나 해제하고 감사 기록을 남긴다.
    async fn set_roster_scope(
        &self,
        request: Request<RosterScope>,
    ) -> Result<Response<ScopeVersion>, Status> {
        let hash = bearer_hash(request.metadata())?;
        let rid = telemetry::request_id(request.metadata());
        let r = request.into_inner();
        let mut tx = self.begin().await?;
        let actor = require_global(&mut tx, &hash, "core.academics.manage").await?;
        let revision = roster::edit_scope(&mut tx, &r).await?;
        if Some(revision) != r.expected_revision {
            audit(
                &mut tx,
                rid,
                actor,
                r.service_id,
                if r.granted {
                    "roster.scope_granted"
                } else {
                    "roster.scope_removed"
                },
                "school_class",
                Some(r.class_id),
            )
            .await?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(ScopeVersion { revision }))
    }
    /// 명단 읽기 권한이 있는 서비스에 스냅샷 ID와 이후 변경분을 읽을 시작 커서를 돌려준다.
    async fn start_snapshot(&self, request: Request<()>) -> Result<Response<Snapshot>, Status> {
        let mut tx = self.begin().await?;
        let hash = bearer_hash(request.metadata())?;
        let rid = telemetry::request_id(request.metadata());
        let service = require_service(&mut tx, &hash, "academic.roster.read").await?;
        let (snapshot, created) = roster::start(&mut tx, service).await?;
        audit_service_read(
            &mut tx,
            rid,
            &hash,
            if created {
                "roster.snapshot_created"
            } else {
                "roster.snapshot_reused"
            },
            &snapshot.snapshot_id,
        )
        .await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(snapshot))
    }
    /// 특정 서비스의 고정된 스냅샷에서 학적 ID 순서로 명단 한 페이지를 읽는다.
    async fn read_snapshot(
        &self,
        request: Request<PageRequest>,
    ) -> Result<Response<RosterPage>, Status> {
        self.roster_page(request, false).await
    }
    /// 스냅샷의 변경 커서 이후로 서비스에 보이는 학적 추가·수정·제거 내역을 읽는다.
    async fn read_changes(
        &self,
        request: Request<PageRequest>,
    ) -> Result<Response<RosterPage>, Status> {
        self.roster_page(request, true).await
    }
    /// 로그인한 사용자가 지정한 서비스와 작업에 대해 유효 기간이 짧은 위임 토큰을 발급받는다.
    async fn delegate(
        &self,
        request: Request<DelegationRequest>,
    ) -> Result<Response<Delegation>, Status> {
        let hash = bearer_hash(request.metadata())?;
        let rid = telemetry::request_id(request.metadata());
        let mut tx = self.begin().await?;
        let result = delegation::issue(&mut tx, &hash, rid, request.into_inner()).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(result))
    }
    /// 호출 서비스의 자격 증명과 위임 토큰을 함께 검증해 현재 작업을 수행할 사용자를 식별한다.
    async fn resolve(&self, request: Request<ResolveRequest>) -> Result<Response<Subject>, Status> {
        let hash = bearer_hash(request.metadata())?;
        let rid = telemetry::request_id(request.metadata());
        let mut tx = self.begin().await?;
        let subject = delegation::resolve(&mut tx, &hash, rid, &request.into_inner()).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(subject))
    }
    /// 담임의 학급 명단 위임을 재검증한 뒤 지정된 학급의 현재 학생만 페이지 단위로 조회한다.
    async fn delegated_roster(
        &self,
        request: Request<ResolveRequest>,
    ) -> Result<Response<RosterPage>, Status> {
        let hash = bearer_hash(request.metadata())?;
        let rid = telemetry::request_id(request.metadata());
        let r = request.into_inner();
        if r.scope != "roster.delegated" {
            return Err(Status::invalid_argument("명단 열람 권한이 필요합니다."));
        }
        let mut tx = self.begin().await?;
        let subject = delegation::resolve(&mut tx, &hash, rid, &r).await?;
        let class = subject.class_id.unwrap();
        let page = roster::class_page(&mut tx, class, r.after, r.limit).await?;
        audit_service_read(
            &mut tx,
            rid,
            &hash,
            "roster.delegated_read",
            &class.to_string(),
        )
        .await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(page))
    }
    /// 원본 유형과 원본 ID를 공통 그룹 ID로 바꾼다.
    async fn resolve_directory_group(
        &self,
        request: Request<DirectorySource>,
    ) -> Result<Response<DirectoryGroup>, Status> {
        directory::resolve_directory_group(self, request).await
    }
    /// 관리자가 사용자 지정 그룹과 첫 버전을 만든다.
    async fn create_directory_group(
        &self,
        request: Request<NewDirectoryGroup>,
    ) -> Result<Response<DirectoryGroup>, Status> {
        directory::create_directory_group(self, request).await
    }
    /// 버전 충돌 검사 후 사용자 지정 구성원을 교체한다.
    async fn replace_directory_members(
        &self,
        request: Request<DirectoryMembership>,
    ) -> Result<Response<DirectoryGroup>, Status> {
        directory::replace_directory_members(self, request).await
    }
    /// 서비스 또는 교사 한 명에게 그룹을 공유하거나 회수한다.
    async fn set_directory_grant(
        &self,
        request: Request<DirectoryGrant>,
    ) -> Result<Response<DirectoryGroup>, Status> {
        directory::set_directory_grant(self, request).await
    }
    /// 현재 교사와 서비스가 함께 승인받은 그룹을 찾는다.
    async fn find_directory_groups(
        &self,
        request: Request<DirectorySearch>,
    ) -> Result<Response<DirectoryGroups>, Status> {
        directory::find_directory_groups(self, request).await
    }
    /// 허용된 그룹의 사용자 이름과 ID를 조회한다.
    async fn find_directory_users(
        &self,
        request: Request<DirectorySearch>,
    ) -> Result<Response<DirectoryUsers>, Status> {
        directory::find_directory_users(self, request).await
    }
    /// 개별 지정한 사용자 전체가 승인 범위에 있는지 확인한다.
    async fn resolve_directory_users(
        &self,
        request: Request<DirectoryIds>,
    ) -> Result<Response<DirectoryUsers>, Status> {
        directory::resolve_directory_users(self, request).await
    }
    /// 지정한 그룹과 개인을 합쳐 고정 또는 동기화 명단을 만든다.
    async fn create_directory_selection(
        &self,
        request: Request<DirectorySelection>,
    ) -> Result<Response<DirectoryUsers>, Status> {
        directory::create_directory_selection(self, request).await
    }
    /// 본인 위임으로 현재 포함된 선택 ID만 확인한다.
    async fn my_directory_selections(
        &self,
        request: Request<DirectorySelf>,
    ) -> Result<Response<DirectoryMatches>, Status> {
        directory::my_directory_selections(self, request).await
    }
    /// 소유 서비스와 교사의 유효 권한을 다시 검사하고 선택 명단을 읽는다.
    async fn read_directory_selection(
        &self,
        request: Request<DirectoryRead>,
    ) -> Result<Response<DirectoryUsers>, Status> {
        directory::read_directory_selection(self, request).await
    }
}
impl SchoolBridge {
    /// 명단 읽기 권한과 스냅샷 소유자를 확인하고, 실제 항목이 반환된 페이지는 서비스 접근 이력에 기록한다.
    async fn roster_page(
        &self,
        request: Request<PageRequest>,
        changes: bool,
    ) -> Result<Response<RosterPage>, Status> {
        let mut tx = self.begin().await?;
        let hash = bearer_hash(request.metadata())?;
        let rid = telemetry::request_id(request.metadata());
        let service = require_service(&mut tx, &hash, "academic.roster.read").await?;
        let input = request.into_inner();
        let id = input.snapshot_id.clone();
        let page = roster::read(&mut tx, service, input, changes).await?;
        if !page.entries.is_empty() {
            audit_service_read(
                &mut tx,
                rid,
                &hash,
                if changes {
                    "roster.changes_read"
                } else {
                    "roster.snapshot_read"
                },
                &id,
            )
            .await?;
        }
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(page))
    }
}

#[cfg(test)]
mod tests;
