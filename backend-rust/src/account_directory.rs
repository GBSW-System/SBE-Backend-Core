use crate::{
    database::Database,
    rpc::directory::*,
    security_support::{bearer_hash, global_actor},
    telemetry,
};
use sqlx::{PgConnection, Postgres, Transaction};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tonic::{Request, Response, Status};
use uuid::Uuid;

mod catalog;
mod credentials;
#[cfg(test)]
mod tests;
mod users;

const ACCOUNTS: &str = "core.accounts.manage";
const PRIVATE: &str = "core.private.manage";
const ACCESS: &str = "core.access.manage";

pub(crate) struct AccountDirectory {
    db: Database,
    hash_slots: Arc<Semaphore>,
}

type Tx = Transaction<'static, Postgres>;

impl AccountDirectory {
    pub(crate) fn new(db: Database, hash_slots: Arc<Semaphore>) -> Self {
        Self { db, hash_slots }
    }

    async fn session<T>(
        &self,
        req: &Request<T>,
        cap: Option<&str>,
        exclusive: bool,
    ) -> Result<Session, Status> {
        let hash = bearer_hash(req.metadata())?;
        let request_id = telemetry::request_id(req.metadata());
        let mut tx = self.db.pool().begin().await.map_err(db_err)?;
        if exclusive {
            sqlx::query("SELECT id FROM permissions WHERE code='core.access.manage' AND service_id IS NULL AND is_system FOR NO KEY UPDATE")
                .fetch_one(&mut *tx).await.map_err(db_err)?;
        }
        let (actor, allowed) = global_actor(&mut tx, &hash, cap.unwrap_or("")).await?;
        if cap.is_some() && !allowed {
            return Err(denied());
        }
        Ok(Session {
            tx,
            actor,
            hash,
            request_id,
        })
    }
}

struct Session {
    tx: Tx,
    actor: i64,
    hash: [u8; 32],
    request_id: Uuid,
}
impl Session {
    async fn finish<T>(self, value: T) -> Result<Response<T>, Status> {
        self.tx.commit().await.map_err(db_err)?;
        Ok(Response::new(value))
    }
    async fn log(
        &mut self,
        event: &str,
        action: &str,
        resource: &str,
        id: i64,
    ) -> Result<(), Status> {
        audit(
            &mut self.tx,
            self.request_id,
            self.actor,
            event,
            action,
            resource,
            id,
        )
        .await
    }
}

async fn audit(
    conn: &mut PgConnection,
    rid: Uuid,
    actor: i64,
    event: &str,
    action: &str,
    resource: &str,
    id: i64,
) -> Result<(), Status> {
    sqlx::query("INSERT INTO audit_logs(request_id,actor_type,actor_user_id,event_type,action,resource_type,resource_id,result)
                 VALUES ($1,'USER',$2,$3::text::audit_logs_event_type,$4,$5,$6,'SUCCESS')")
        .bind(rid.to_string()).bind(actor).bind(event).bind(action).bind(resource).bind(id.to_string()).execute(conn).await.map_err(db_err)?;
    Ok(())
}
async fn history(
    conn: &mut PgConnection,
    actor: i64,
    target: i64,
    event: &str,
) -> Result<(), Status> {
    sqlx::query("INSERT INTO user_history (user_id,actor_user_id,event_type) VALUES($1,$2,$3::text::user_history_event_type)")
        .bind(target).bind(actor).bind(event).execute(conn).await.map_err(db_err)?;
    Ok(())
}
fn db_err(e: sqlx::Error) -> Status {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            Status::already_exists("이미 사용 중입니다.")
        }
        sqlx::Error::Database(d) if d.is_foreign_key_violation() => missing(),
        sqlx::Error::Database(d)
            if matches!(
                d.code().as_deref(),
                Some("22007" | "22008" | "22009" | "22P02" | "23514")
            ) =>
        {
            invalid()
        }
        sqlx::Error::Database(d) if matches!(d.code().as_deref(), Some("40001" | "40P01")) => {
            conflict()
        }
        _ => {
            telemetry::log_db_error("account_directory", None, None, &e);
            Status::internal("요청 처리에 실패했습니다.")
        }
    }
}
fn invalid() -> Status {
    Status::invalid_argument("입력값을 확인하세요.")
}
fn missing() -> Status {
    Status::not_found("대상을 찾을 수 없습니다.")
}
fn denied() -> Status {
    Status::permission_denied("이 작업에 필요한 권한이 없습니다.")
}
fn conflict() -> Status {
    Status::aborted("변경 상태를 확인한 후 다시 시도하세요.")
}
fn id(v: i64) -> Result<i64, Status> {
    if v > 0 { Ok(v) } else { Err(invalid()) }
}
fn after(v: Option<i64>) -> Result<i64, Status> {
    v.map(id).transpose().map(|v| v.unwrap_or(0))
}
fn revision(v: Option<i64>) -> Result<i64, Status> {
    v.filter(|x| *x >= 0).ok_or_else(invalid)
}
fn valid_text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && !s.chars().any(char::is_control) && s.chars().count() <= max
}
fn page<T>(items: &mut Vec<T>, key: impl Fn(&T) -> i64) -> Option<i64> {
    if items.len() <= 20 {
        return None;
    }
    items.truncate(20);
    items.last().map(key)
}
// 계정 관리자에게 다른 관리자의 자격 증명을 인수할 권한이 생기지 않도록 보호한다.
async fn guard_privileged(conn: &mut PgConnection, actor: i64, target: i64) -> Result<(), Status> {
    let protected:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM user_permissions up JOIN permissions p ON p.id=up.permission_id WHERE up.user_id=$1 AND up.effect='ALLOW' AND p.is_system AND p.service_id IS NULL AND (up.expires_at IS NULL OR up.expires_at>now())
      UNION ALL SELECT FROM user_roles ur JOIN role_permissions rp USING(role_id) JOIN permissions p ON p.id=rp.permission_id WHERE ur.user_id=$1 AND p.is_system AND p.service_id IS NULL AND (ur.expires_at IS NULL OR ur.expires_at>now()))")
      .bind(target).fetch_one(&mut *conn).await.map_err(db_err)?;
    if protected && !capability(conn, actor, ACCESS).await? {
        return Err(denied());
    }
    Ok(())
}
async fn capability(conn: &mut PgConnection, actor: i64, cap: &str) -> Result<bool, Status> {
    sqlx::query_scalar("SELECT EXISTS(SELECT FROM users u JOIN permissions p ON p.code=$2 AND p.is_system AND p.is_active AND p.service_id IS NULL
       LEFT JOIN user_permissions up ON up.user_id=u.id AND up.permission_id=p.id AND up.assigned_at<=now() AND (up.expires_at IS NULL OR up.expires_at>now())
       WHERE u.id=$1 AND u.status='ACTIVE' AND coalesce(up.effect='ALLOW',EXISTS(SELECT FROM user_roles ur JOIN roles r ON r.id=ur.role_id AND r.is_active JOIN role_permissions rp ON rp.role_id=r.id WHERE ur.user_id=u.id AND rp.permission_id=p.id AND ur.assigned_at<=now() AND (ur.expires_at IS NULL OR ur.expires_at>now()))))")
       .bind(actor).bind(cap).fetch_one(conn).await.map_err(db_err)
}
#[tonic::async_trait]
impl account_directory_server::AccountDirectory for AccountDirectory {
    async fn issue_ticket(
        &self,
        req: Request<IssueTicketRequest>,
    ) -> Result<Response<IssuedTicket>, Status> {
        credentials::issue_ticket(self, req).await
    }
    async fn redeem_ticket(
        &self,
        req: Request<RedeemTicketRequest>,
    ) -> Result<Response<()>, Status> {
        credentials::redeem_ticket(self, req).await
    }
    async fn request_password_reset(
        &self,
        req: Request<ResetRequest>,
    ) -> Result<Response<()>, Status> {
        credentials::request_password_reset(self, req).await
    }
    async fn list_reset_requests(
        &self,
        req: Request<PageRequest>,
    ) -> Result<Response<UserPage>, Status> {
        users::list_reset_requests(self, req).await
    }
    async fn change_password(&self, req: Request<PasswordChange>) -> Result<Response<()>, Status> {
        credentials::change_password(self, req).await
    }
    async fn get_user(&self, req: Request<UserTarget>) -> Result<Response<UserSummary>, Status> {
        users::get_user(self, req).await
    }
    async fn list_users(&self, req: Request<PageRequest>) -> Result<Response<UserPage>, Status> {
        users::list_users(self, req).await
    }
    async fn update_user(&self, req: Request<UserChange>) -> Result<Response<UserSummary>, Status> {
        users::update_user(self, req).await
    }
    async fn list_sessions(
        &self,
        req: Request<SessionPageRequest>,
    ) -> Result<Response<SessionPage>, Status> {
        users::list_sessions(self, req).await
    }
    async fn revoke_sessions(&self, req: Request<RevokeRequest>) -> Result<Response<()>, Status> {
        users::revoke_sessions(self, req).await
    }
    async fn get_preferences(&self, req: Request<()>) -> Result<Response<Preferences>, Status> {
        users::get_preferences(self, req).await
    }
    async fn update_preferences(
        &self,
        req: Request<PreferenceChange>,
    ) -> Result<Response<Preferences>, Status> {
        users::update_preferences(self, req).await
    }
    async fn get_private_profile(
        &self,
        req: Request<UserTarget>,
    ) -> Result<Response<PrivateProfile>, Status> {
        users::get_private_profile(self, req).await
    }
    async fn update_private_profile(
        &self,
        req: Request<PrivateChange>,
    ) -> Result<Response<PrivateProfile>, Status> {
        users::update_private_profile(self, req).await
    }
    async fn list_catalog(
        &self,
        req: Request<CatalogQuery>,
    ) -> Result<Response<CatalogPage>, Status> {
        catalog::list_catalog(self, req).await
    }
    async fn list_service_permissions(
        &self,
        req: Request<ServicePermissionsQuery>,
    ) -> Result<Response<CatalogPage>, Status> {
        catalog::list_service_permissions(self, req).await
    }
    async fn get_catalog(
        &self,
        req: Request<CatalogTarget>,
    ) -> Result<Response<CatalogEntry>, Status> {
        catalog::get_catalog(self, req).await
    }
    async fn save_catalog(
        &self,
        req: Request<CatalogChange>,
    ) -> Result<Response<CatalogEntry>, Status> {
        catalog::save_catalog(self, req).await
    }
    async fn bind_role_permission(
        &self,
        req: Request<RoleBinding>,
    ) -> Result<Response<CatalogEntry>, Status> {
        catalog::bind_role_permission(self, req).await
    }
    async fn list_role_permissions(
        &self,
        req: Request<RolePageRequest>,
    ) -> Result<Response<CatalogPage>, Status> {
        catalog::list_role_permissions(self, req).await
    }
    async fn effective_permissions(
        &self,
        req: Request<UserPageRequest>,
    ) -> Result<Response<EffectivePage>, Status> {
        catalog::effective_permissions(self, req).await
    }
    async fn user_history(
        &self,
        req: Request<UserPageRequest>,
    ) -> Result<Response<HistoryPage>, Status> {
        users::user_history(self, req).await
    }
}
