//! 계정 디렉터리 RPC가 공유하는 세션 검증·트랜잭션·감사 기록을 정의하고 자격 증명, 사용자, 권한 목록 요청을 연결한다.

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

mod bootstrap;
mod catalog;
mod credentials;
#[cfg(test)]
mod tests;
mod users;

const ACCOUNTS: &str = "core.accounts.manage";
const PRIVATE: &str = "core.private.manage";
const ACCESS: &str = "core.access.manage";

/// 계정·권한 관리 RPC에 필요한 DB 풀과 로그인 처리와 공유하는 비밀번호 해시 작업 슬롯을 보관한다.
pub(crate) struct AccountDirectory {
    db: Database,
    hash_slots: Arc<Semaphore>,
}

/// 풀에서 빌려 온 연결을 소유하는 PostgreSQL 트랜잭션이다. 세션의 접근 판정과 실제 변경에 같은 연결을 쓴다.
type Tx = Transaction<'static, Postgres>;

impl AccountDirectory {
    /// 계정 조회·갱신에 사용할 데이터베이스와 Argon2 작업 한도를 받는다.
    pub(crate) fn new(db: Database, hash_slots: Arc<Semaphore>) -> Self {
        Self { db, hash_slots }
    }

    /// 세션을 인증하고 선택한 권한을 확인한다. 권한 변경과 직렬화해야 하는 작업은 관리 권한 행부터 잠근다.
    async fn session<T>(
        &self,
        req: &Request<T>,
        cap: Option<&str>,
        exclusive: bool,
    ) -> Result<Session, Status> {
        let hash = bearer_hash(req.metadata())?;
        let request_id = telemetry::request_id(req.metadata());
        let mut tx = self.db.pool().begin().await.map_err(db_err)?;
        crate::security_support::preauthorize(&mut tx, &hash, cap).await?;
        let (actor, allowed) = crate::security_support::actor_after_precheck(
            &mut tx,
            &hash,
            cap.unwrap_or(""),
            exclusive,
        )
        .await?;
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

/// 한 요청의 트랜잭션과 작업자 ID·세션 해시·추적 ID를 묶어 변경 및 감사에 사용한다.
struct Session {
    tx: Tx,
    actor: i64,
    hash: [u8; 32],
    request_id: Uuid,
}
impl Session {
    /// 트랜잭션이 커밋된 후에만 값을 gRPC 성공 응답으로 돌려준다.
    async fn finish<T>(self, value: T) -> Result<Response<T>, Status> {
        self.tx.commit().await.map_err(db_err)?;
        Ok(Response::new(value))
    }
    /// 세션의 추적 ID와 사용자 ID로 현재 작업 및 대상 자원을 감사 로그에 적는다.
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

/// 제공된 연결에 요청 ID, 작업자, 이벤트 종류 및 대상 ID를 포함한 성공 감사 행을 추가한다.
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
/// 대상 계정에 발생한 변경 종류와 작업자 ID를 사용자 이력에 추가한다.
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
/// PostgreSQL의 중복·참조·형식·동시성 오류를 계정 RPC의 상태로 바꾸고 예상하지 못한 오류는 서버에 기록한다.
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
/// 요청 필드가 계정 API의 형식이나 범위를 벗어난 경우의 gRPC 오류다.
fn invalid() -> Status {
    Status::invalid_argument("입력값을 확인하세요.")
}
/// 조회 또는 변경 대상으로 지정한 계정·역할·권한 등의 자료가 없는 경우를 나타낸다.
fn missing() -> Status {
    Status::not_found("대상을 찾을 수 없습니다.")
}
/// 현재 작업에 필요한 관리 권한이나 자원 접근 권한이 부족할 때 반환한다.
fn denied() -> Status {
    Status::permission_denied("이 작업에 필요한 권한이 없습니다.")
}
/// 리비전이나 동시 변경 충돌로 클라이언트가 현재 상태를 다시 읽어야 함을 나타낸다.
fn conflict() -> Status {
    Status::aborted("변경 상태를 확인한 후 다시 시도하세요.")
}
/// 양의 식별자만 통과시키고 0이나 음수에는 입력 오류를 반환한다.
fn id(v: i64) -> Result<i64, Status> {
    if v > 0 { Ok(v) } else { Err(invalid()) }
}
/// 생략한 커서는 첫 페이지를 뜻하는 0으로 바꾸고 명시된 커서는 양수인지 확인한다.
fn after(v: Option<i64>) -> Result<i64, Status> {
    v.map(id).transpose().map(|v| v.unwrap_or(0))
}
/// 수정 요청에 기대 리비전이 있고 0 이상인지 확인한다. 0은 최초로 설정을 기록할 때도 쓰인다.
fn revision(v: Option<i64>) -> Result<i64, Status> {
    v.filter(|x| *x >= 0).ok_or_else(invalid)
}
/// 공백만 있는 문자열, 제어 문자가 들어간 문자열, 지정 길이를 넘는 문자열을 걸러낸다.
fn valid_text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && !s.chars().any(char::is_control) && s.chars().count() <= max
}
/// 최대 20건을 반환하도록 결과를 줄이고, 추가 행이 있었으면 마지막으로 보낸 항목의 키를 다음 커서로 돌려준다.
fn page<T>(items: &mut Vec<T>, key: impl Fn(&T) -> i64) -> Option<i64> {
    if items.len() <= 20 {
        return None;
    }
    items.truncate(20);
    items.last().map(key)
}
// 계정 관리자에게 다른 관리자의 자격 증명을 인수할 권한이 생기지 않도록 보호한다.
/// 대상이 시스템 권한을 직접 또는 역할로 부여받은 계정이면 작업자에게 접근 관리 권한까지 있는지 확인한다.
async fn guard_privileged(conn: &mut PgConnection, actor: i64, target: i64) -> Result<(), Status> {
    let protected:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM user_permissions up JOIN permissions p ON p.id=up.permission_id WHERE up.user_id=$1 AND up.effect='ALLOW' AND (p.is_system OR p.service_id IS NOT NULL) AND (up.expires_at IS NULL OR up.expires_at>now())
      UNION ALL SELECT FROM user_roles ur JOIN role_permissions rp USING(role_id) JOIN permissions p ON p.id=rp.permission_id WHERE ur.user_id=$1 AND (p.is_system OR p.service_id IS NOT NULL) AND (ur.expires_at IS NULL OR ur.expires_at>now()))")
      .bind(target).fetch_one(&mut *conn).await.map_err(db_err)?;
    if protected {
        crate::security_support::require_permanent_manager(conn, actor).await?;
    }
    Ok(())
}
/// 활성 시스템 권한의 직접 지정과 역할 상속, 부여·만료 시각을 평가해 사용자가 권한을 갖는지 반환한다.
async fn capability(conn: &mut PgConnection, actor: i64, cap: &str) -> Result<bool, Status> {
    sqlx::query_scalar("SELECT EXISTS(SELECT FROM users u JOIN permissions p ON p.code=$2 AND p.is_system AND p.is_active AND p.service_id IS NULL
       LEFT JOIN user_permissions up ON up.user_id=u.id AND up.permission_id=p.id AND up.assigned_at<=now() AND (up.expires_at IS NULL OR up.expires_at>now())
       WHERE u.id=$1 AND u.status='ACTIVE' AND coalesce(up.effect='ALLOW',EXISTS(SELECT FROM user_roles ur JOIN roles r ON r.id=ur.role_id AND r.is_active JOIN role_permissions rp ON rp.role_id=r.id WHERE ur.user_id=u.id AND rp.permission_id=p.id AND ur.assigned_at<=now() AND (ur.expires_at IS NULL OR ur.expires_at>now()))))")
       .bind(actor).bind(cap).fetch_one(conn).await.map_err(db_err)
}
#[tonic::async_trait]
impl account_directory_server::AccountDirectory for AccountDirectory {
    /// 관리자가 초대 또는 비밀번호 재설정에 쓸 일회용 티켓을 발급하도록 요청한다.
    async fn issue_ticket(
        &self,
        req: Request<IssueTicketRequest>,
    ) -> Result<Response<IssuedTicket>, Status> {
        credentials::issue_ticket(self, req).await
    }
    /// 발급 목적과 토큰을 검증한 뒤 일회용 티켓으로 로그인 자격 증명을 설정한다.
    async fn redeem_ticket(
        &self,
        req: Request<RedeemTicketRequest>,
    ) -> Result<Response<()>, Status> {
        credentials::redeem_ticket(self, req).await
    }
    /// 로그인 ID에 대해 재설정 요청을 접수한다. 미등록 계정도 같은 공개 응답을 받는다.
    async fn request_password_reset(
        &self,
        req: Request<ResetRequest>,
    ) -> Result<Response<()>, Status> {
        credentials::request_password_reset(self, req).await
    }
    /// 검토가 끝난 재설정 요청은 기존 접수 기간 동안 닫아 둔다.
    async fn dismiss_reset_request(
        &self,
        req: Request<UserTarget>,
    ) -> Result<Response<()>, Status> {
        let mut s = self.session(&req, Some(ACCOUNTS), false).await?;
        let target = id(req.get_ref().user_id.ok_or_else(invalid)?)?;
        let n=sqlx::query("UPDATE password_reset_requests SET dismissed_at=statement_timestamp()
            WHERE user_id=$1 AND dismissed_at IS NULL AND requested_at>statement_timestamp()-interval '24 hours'")
            .bind(target).execute(&mut *s.tx).await.map_err(db_err)?.rows_affected();
        if n > 0 {
            s.log("SECURITY", "password.reset_dismissed", "user", target)
                .await?;
        }
        s.finish(()).await
    }
    /// 계정 관리자가 처리할 비밀번호 재설정 요청자를 커서 페이지로 조회한다.
    async fn list_reset_requests(
        &self,
        req: Request<PageRequest>,
    ) -> Result<Response<UserPage>, Status> {
        users::list_reset_requests(self, req).await
    }
    /// 로그인 사용자의 기존 비밀번호를 검증한 뒤 새 해시로 교체하고 기존 접근 수단을 정리한다.
    async fn change_password(&self, req: Request<PasswordChange>) -> Result<Response<()>, Status> {
        credentials::change_password(self, req).await
    }
    /// 세션 사용자 자신의 계정 또는 관리자가 지정한 계정 요약을 반환한다.
    async fn get_user(&self, req: Request<UserTarget>) -> Result<Response<UserSummary>, Status> {
        users::get_user(self, req).await
    }
    /// 관리자가 검색 조건·커서로 사용자 요약 목록을 읽도록 한다.
    async fn list_users(&self, req: Request<PageRequest>) -> Result<Response<UserPage>, Status> {
        users::list_users(self, req).await
    }
    /// 대상 계정의 기대 리비전을 확인하며 이름이나 상태를 변경한다.
    async fn update_user(&self, req: Request<UserChange>) -> Result<Response<UserSummary>, Status> {
        users::update_user(self, req).await
    }
    /// 호출자에게 자신의 유효한 세션 목록과 현재 요청의 세션 표시를 반환한다.
    async fn list_sessions(
        &self,
        req: Request<SessionPageRequest>,
    ) -> Result<Response<SessionPage>, Status> {
        users::list_sessions(self, req).await
    }
    /// 일반 사용자가 자신의 지정 세션을 폐기하거나 관리자가 대상 계정의 세션을 회수하도록 한다.
    async fn revoke_sessions(&self, req: Request<RevokeRequest>) -> Result<Response<()>, Status> {
        users::revoke_sessions(self, req).await
    }
    /// 로그인 사용자의 알림·언어·시간대 등 환경설정을 반환한다.
    async fn get_preferences(&self, req: Request<()>) -> Result<Response<Preferences>, Status> {
        users::get_preferences(self, req).await
    }
    /// 기대 리비전에 맞을 때 요청에 포함된 사용자 환경설정만 변경한다.
    async fn update_preferences(
        &self,
        req: Request<PreferenceChange>,
    ) -> Result<Response<Preferences>, Status> {
        users::update_preferences(self, req).await
    }
    /// 본인 또는 개인정보 관리 권한이 있는 사용자가 연락처·생년월일을 조회하고 접근을 감사에 남긴다.
    async fn get_private_profile(
        &self,
        req: Request<UserTarget>,
    ) -> Result<Response<PrivateProfile>, Status> {
        users::get_private_profile(self, req).await
    }
    /// 기대 리비전을 확인하고 권한 범위에 따라 지정된 개인정보 필드를 수정한다.
    async fn update_private_profile(
        &self,
        req: Request<PrivateChange>,
    ) -> Result<Response<PrivateProfile>, Status> {
        users::update_private_profile(self, req).await
    }
    /// 역할 또는 권한 정의를 ID 커서 순서의 페이지로 읽는다.
    async fn list_catalog(
        &self,
        req: Request<CatalogQuery>,
    ) -> Result<Response<CatalogPage>, Status> {
        catalog::list_catalog(self, req).await
    }
    /// 한 서비스에 소속된 권한 정의만 조회해 전역·다른 서비스의 권한과 구분한다.
    async fn list_service_permissions(
        &self,
        req: Request<ServicePermissionsQuery>,
    ) -> Result<Response<CatalogPage>, Status> {
        catalog::list_service_permissions(self, req).await
    }
    /// 종류와 ID로 역할 또는 권한 정의 한 건을 조회한다.
    async fn get_catalog(
        &self,
        req: Request<CatalogTarget>,
    ) -> Result<Response<CatalogEntry>, Status> {
        catalog::get_catalog(self, req).await
    }
    /// 사용자 정의 역할·권한을 생성하거나 기존 정의의 표시 이름과 활성 상태를 변경한다.
    async fn save_catalog(
        &self,
        req: Request<CatalogChange>,
    ) -> Result<Response<CatalogEntry>, Status> {
        catalog::save_catalog(self, req).await
    }
    /// 기대 리비전을 확인하며 사용자 정의 역할에 권한을 연결하거나 해제한다.
    async fn bind_role_permission(
        &self,
        req: Request<RoleBinding>,
    ) -> Result<Response<CatalogEntry>, Status> {
        catalog::bind_role_permission(self, req).await
    }
    /// 지정한 역할에 연결된 권한 목록을 커서 단위로 조회한다.
    async fn list_role_permissions(
        &self,
        req: Request<RolePageRequest>,
    ) -> Result<Response<CatalogPage>, Status> {
        catalog::list_role_permissions(self, req).await
    }
    /// 사용자에게 직접 지정하거나 활성 역할로 상속한 권한의 최종 효과와 출처를 조회한다.
    async fn effective_permissions(
        &self,
        req: Request<UserPageRequest>,
    ) -> Result<Response<EffectivePage>, Status> {
        catalog::effective_permissions(self, req).await
    }
    /// 대상 계정의 변경 사건을 작업자와 발생 시각이 포함된 페이지로 반환한다.
    async fn user_history(
        &self,
        req: Request<UserPageRequest>,
    ) -> Result<Response<HistoryPage>, Status> {
        users::user_history(self, req).await
    }
    /// 로컬 게이트웨이가 전달한 최초 관리자 생성 요청을 누적 2회 한도 안에서 처리한다.
    async fn create_bootstrap_account(
        &self,
        req: Request<BootstrapAccountRequest>,
    ) -> Result<Response<BootstrapAccountResult>, Status> {
        bootstrap::create_bootstrap_account(self, req).await
    }
}

/// 사용자 세션과 일회성 인증 상태를 만료 순서대로 소량씩 정리한다.
pub(crate) async fn prune_expired(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    crate::authentication::log_logout_denials();
    for query in [
        "DELETE FROM user_sessions WHERE id IN (SELECT id FROM user_sessions WHERE expires_at <= now() ORDER BY expires_at LIMIT 500 FOR UPDATE SKIP LOCKED)",
        "DELETE FROM user_sessions WHERE id IN (SELECT id FROM user_sessions WHERE revoked_at IS NOT NULL ORDER BY revoked_at LIMIT 500 FOR UPDATE SKIP LOCKED)",
        "DELETE FROM account_tickets WHERE user_id IN (SELECT user_id FROM account_tickets WHERE expires_at <= now() ORDER BY expires_at LIMIT 500 FOR UPDATE SKIP LOCKED)",
        "DELETE FROM password_reset_requests WHERE user_id IN (SELECT user_id FROM password_reset_requests WHERE requested_at <= now()-interval '24 hours' ORDER BY requested_at LIMIT 500 FOR UPDATE SKIP LOCKED)",
        "DELETE FROM password_change_attempts WHERE user_id IN (SELECT user_id FROM password_change_attempts WHERE expires_at <= now() ORDER BY expires_at LIMIT 500 FOR UPDATE SKIP LOCKED)",
        "DELETE FROM account_login_failures WHERE (user_id,source_hash) IN (SELECT user_id,source_hash FROM account_login_failures WHERE expires_at <= now() ORDER BY expires_at LIMIT 500 FOR UPDATE SKIP LOCKED)",
    ] {
        sqlx::query(query).execute(pool).await?;
    }
    Ok(())
}
