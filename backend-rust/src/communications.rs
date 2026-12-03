//! 사용자 알림함과 학교 공지를 제공한다. 서비스와 사용자 자격 증명을 작업 종류별로 검사한다.

mod announcements;
mod notifications;
#[cfg(test)]
mod tests;

use crate::database::Database;
use crate::rpc::communications::{communications_server::Communications, *};
use crate::security_support::{bearer_hash, global_actor, require_global};
use crate::telemetry;
use sqlx::{Postgres, Transaction};
use tonic::{Request, Response, Status, metadata::MetadataMap};

type Tx = Transaction<'static, Postgres>;
type Reply<T> = Result<Response<T>, Status>;

const ANNOUNCEMENTS_MANAGE: &str = "core.announcements.manage";
const SERVICE_MANAGE: &str = "core.services.manage";

pub(crate) struct CommunicationsHandler(Database);

impl CommunicationsHandler {
    pub(crate) fn new(db: Database) -> Self {
        Self(db)
    }

    async fn transaction(&self) -> Result<Tx, Status> {
        self.0.pool().begin().await.map_err(db_error)
    }

    async fn user(
        &self,
        meta: &MetadataMap,
        permission: Option<&str>,
    ) -> Result<(Tx, i64), Status> {
        let hash = bearer_hash(meta)?;
        let mut tx = self.transaction().await?;
        let user = match permission {
            Some(permission) => require_global(&mut tx, &hash, permission).await?,
            None => global_actor(&mut tx, &hash, "").await?.0,
        };
        Ok((tx, user))
    }
}

async fn finish<T>(tx: Tx, result: T) -> Reply<T> {
    tx.commit().await.map_err(db_error)?;
    Ok(Response::new(result))
}

fn db_error(error: sqlx::Error) -> Status {
    telemetry::log_db_error("communications", None, None, &error);
    Status::internal("알림 또는 공지 요청을 처리할 수 없습니다.")
}

fn invalid() -> Status {
    Status::invalid_argument("입력값을 확인하세요.")
}

fn missing() -> Status {
    Status::not_found("요청한 항목을 찾을 수 없습니다.")
}

fn conflict() -> Status {
    Status::aborted("기대 리비전 또는 중복 방지 키가 일치하지 않습니다.")
}

fn positive(value: i64) -> Result<i64, Status> {
    (value > 0).then_some(value).ok_or_else(invalid)
}

fn before(value: Option<i64>) -> Result<Option<i64>, Status> {
    value.map(positive).transpose()
}

fn page_size(value: Option<i32>) -> Result<usize, Status> {
    let size = value.unwrap_or(20);
    (1..=50)
        .contains(&size)
        .then_some(size as usize)
        .ok_or_else(invalid)
}

fn expected(value: Option<i64>) -> Result<i64, Status> {
    value.filter(|r| *r >= 0).ok_or_else(invalid)
}

fn text(value: &str, limit: usize, multiline: bool) -> Result<&str, Status> {
    let value = value.trim();
    if value.is_empty()
        || value.chars().count() > limit
        || value
            .chars()
            .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\r' | '\t')))
    {
        Err(invalid())
    } else {
        Ok(value)
    }
}

#[tonic::async_trait]
impl Communications for CommunicationsHandler {
    async fn send_notification(
        &self,
        request: Request<SendNotificationRequest>,
    ) -> Reply<NotificationId> {
        notifications::send(self, request).await
    }

    async fn list_notifications(
        &self,
        request: Request<NotificationPageRequest>,
    ) -> Reply<NotificationPage> {
        notifications::list(self, request).await
    }

    async fn count_unread(&self, request: Request<()>) -> Reply<UnreadCount> {
        notifications::count(self, request).await
    }

    async fn read_notification(&self, request: Request<NotificationId>) -> Reply<()> {
        notifications::read(self, request).await
    }

    async fn list_notification_types(
        &self,
        request: Request<NotificationTypePageRequest>,
    ) -> Reply<NotificationTypePage> {
        notifications::list_types(self, request).await
    }

    async fn save_notification_type(
        &self,
        request: Request<NotificationTypeWrite>,
    ) -> Reply<NotificationType> {
        notifications::save_type(self, request).await
    }

    async fn list_announcements(
        &self,
        request: Request<AnnouncementsPageRequest>,
    ) -> Reply<AnnouncementsPage> {
        announcements::list(self, request).await
    }

    async fn get_announcement(&self, request: Request<AnnouncementQuery>) -> Reply<Announcement> {
        announcements::get(self, request).await
    }

    async fn create_announcement(
        &self,
        request: Request<AnnouncementWrite>,
    ) -> Reply<Announcement> {
        announcements::create(self, request).await
    }

    async fn update_announcement(
        &self,
        request: Request<AnnouncementWrite>,
    ) -> Reply<Announcement> {
        announcements::update(self, request).await
    }

    async fn list_announcement_revisions(
        &self,
        request: Request<AnnouncementRevisionPageRequest>,
    ) -> Reply<AnnouncementRevisionPage> {
        announcements::history(self, request).await
    }

    async fn acknowledge_announcement(&self, request: Request<AcknowledgmentWrite>) -> Reply<()> {
        announcements::acknowledge(self, request).await
    }

    async fn list_acknowledgments(
        &self,
        request: Request<AcknowledgmentPageRequest>,
    ) -> Reply<AcknowledgmentPage> {
        announcements::list_acknowledgments(self, request).await
    }
}
