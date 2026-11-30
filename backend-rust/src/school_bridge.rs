use crate::rpc::bridge::school_bridge_server as bridge_rpc_impl;
use crate::{
    rpc::bridge::*,
    database::Database,
    school_services::require_service,
    security_support::{bearer_hash, require_global},
    telemetry,
};
use bridge_rpc_impl::SchoolBridge as BridgeApi;
use chrono::{DateTime, Utc};
use sqlx::{PgConnection, Postgres, Transaction};
use tonic::{Request, Response, Status};
use uuid::Uuid;

mod delegation;
mod roster;

pub(crate) struct SchoolBridge {
    db: Database,
}
impl SchoolBridge {
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }
    async fn begin(&self) -> Result<Transaction<'_, Postgres>, Status> {
        self.db.pool().begin().await.map_err(db_error)
    }
}

fn db_error(e: sqlx::Error) -> Status {
    telemetry::log_db_error("school.bridge", None, None, &e);
    Status::internal("학교 서비스 연동 요청을 처리할 수 없습니다.")
}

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

async fn audit_service_read(
    db: &mut PgConnection,
    rid: Uuid,
    hash: &[u8; 32],
    action: &str,
    id: &str,
) -> Result<(), Status> {
    sqlx::query("INSERT INTO audit_logs(request_id,service_id,actor_type,actor_service_account_id,event_type,action,resource_type,resource_id,result)
        SELECT $1,service_id,'SERVICE',id,'ACCESS',$3,'roster_snapshot',$4,'SUCCESS' FROM service_accounts WHERE token_hash=$2")
        .bind(rid.to_string()).bind(hash.as_slice()).bind(action).bind(id).execute(db).await.map_err(db_error)?;
    Ok(())
}

#[tonic::async_trait]
impl BridgeApi for SchoolBridge {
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
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(ScopeVersion { revision }))
    }
    async fn start_snapshot(&self, request: Request<()>) -> Result<Response<Snapshot>, Status> {
        let mut tx = self.begin().await?;
        let hash = bearer_hash(request.metadata())?;
        let rid = telemetry::request_id(request.metadata());
        let service = require_service(&mut tx, &hash, "academic.roster.read").await?;
        let snapshot = roster::start(&mut tx, service).await?;
        audit_service_read(
            &mut tx,
            rid,
            &hash,
            "roster.snapshot_created",
            &snapshot.snapshot_id,
        )
        .await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(snapshot))
    }
    async fn read_snapshot(
        &self,
        request: Request<PageRequest>,
    ) -> Result<Response<RosterPage>, Status> {
        self.roster_page(request, false).await
    }
    async fn read_changes(
        &self,
        request: Request<PageRequest>,
    ) -> Result<Response<RosterPage>, Status> {
        self.roster_page(request, true).await
    }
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
    async fn resolve(&self, request: Request<ResolveRequest>) -> Result<Response<Subject>, Status> {
        let hash = bearer_hash(request.metadata())?;
        let rid = telemetry::request_id(request.metadata());
        let mut tx = self.begin().await?;
        let subject = delegation::resolve(&mut tx, &hash, rid, &request.into_inner()).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(subject))
    }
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
        let page = roster::class_page(&mut tx, subject.class_id.unwrap(), r.after, r.limit).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(Response::new(page))
    }
}
impl SchoolBridge {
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
