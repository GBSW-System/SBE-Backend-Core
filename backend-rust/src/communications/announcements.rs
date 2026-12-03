//! 대상별 공지와 버전별 열람 확인을 관리한다.

use super::*;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

type AnnouncementRow = (
    i64,
    i64,
    String,
    String,
    String,
    Option<i64>,
    bool,
    bool,
    OffsetDateTime,
    Option<OffsetDateTime>,
);

macro_rules! columns {
    () => {"r.announcement_id,r.revision,r.title,r.body,r.audience,coalesce(r.class_id,r.club_id),r.published,r.requires_acknowledgment,r.updated_at"};
}
const CURRENT: &str = concat!(
    "SELECT ", columns!(), ", v.acknowledged_at
     FROM announcements a JOIN announcement_revisions r ON r.announcement_id=a.id AND r.revision=a.revision
     LEFT JOIN announcement_acknowledgments v ON v.announcement_id=a.id AND v.revision=r.revision AND v.user_id=$1
     WHERE a.id=$2 AND ($3 OR (r.published AND sbe_notice_audience_visible(r.audience,r.class_id,r.club_id,$1)))"
);
const PAGE: &str = concat!(
    "SELECT ", columns!(), ", v.acknowledged_at
     FROM announcements a JOIN announcement_revisions r ON r.announcement_id=a.id AND r.revision=a.revision
     LEFT JOIN announcement_acknowledgments v ON v.announcement_id=a.id AND v.revision=r.revision AND v.user_id=$1
     WHERE ($2::bigint IS NULL OR a.id<$2) AND ($3 OR (r.published AND sbe_notice_audience_visible(r.audience,r.class_id,r.club_id,$1)))
     ORDER BY a.id DESC LIMIT $4"
);
const HISTORY: &str = concat!(
    "SELECT ",
    columns!(),
    ", NULL::timestamptz FROM announcement_revisions r
     WHERE r.announcement_id=$1 AND ($2::bigint IS NULL OR r.revision<$2)
     ORDER BY r.revision DESC LIMIT $3"
);

fn message(
    (
        id,
        revision,
        title,
        body,
        audience,
        target_id,
        published,
        requires_acknowledgment,
        updated_at,
        acknowledged_at,
    ): AnnouncementRow,
) -> Announcement {
    Announcement {
        id,
        revision,
        title,
        body,
        audience,
        target_id,
        published,
        requires_acknowledgment,
        updated_at_unix_seconds: updated_at.unix_timestamp(),
        acknowledged_at_unix_seconds: acknowledged_at.map(|value| value.unix_timestamp()),
    }
}

pub(super) async fn list(
    handler: &CommunicationsHandler,
    request: Request<AnnouncementsPageRequest>,
) -> Reply<AnnouncementsPage> {
    let (mut tx, actor) = handler
        .user(
            request.metadata(),
            request.get_ref().admin.then_some(ANNOUNCEMENTS_MANAGE),
        )
        .await?;
    let q = request.into_inner();
    let limit = page_size(q.limit)?;
    let mut rows: Vec<AnnouncementRow> = sqlx::query_as(PAGE)
        .bind(actor)
        .bind(before(q.before_id)?)
        .bind(q.admin)
        .bind((limit + 1) as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next_before_id = rows.last().filter(|_| more).map(|row| row.0);
    finish(
        tx,
        AnnouncementsPage {
            items: rows.into_iter().map(message).collect(),
            next_before_id,
        },
    )
    .await
}

pub(super) async fn get(
    handler: &CommunicationsHandler,
    request: Request<AnnouncementQuery>,
) -> Reply<Announcement> {
    let (mut tx, actor) = handler
        .user(
            request.metadata(),
            request.get_ref().admin.then_some(ANNOUNCEMENTS_MANAGE),
        )
        .await?;
    let q = request.into_inner();
    let row = current(&mut tx, actor, positive(q.id)?, q.admin).await?;
    finish(tx, row).await
}

async fn current(
    db: &mut PgConnection,
    actor: i64,
    id: i64,
    admin: bool,
) -> Result<Announcement, Status> {
    let row = sqlx::query_as(CURRENT)
        .bind(actor)
        .bind(id)
        .bind(admin)
        .fetch_optional(db)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    Ok(message(row))
}

struct RevisionFields<'a> {
    title: &'a str,
    body: &'a str,
    audience: &'a str,
    class_id: Option<i64>,
    club_id: Option<i64>,
    published: bool,
    requires_acknowledgment: bool,
}

impl<'a> RevisionFields<'a> {
    async fn from(db: &mut PgConnection, q: &'a AnnouncementWrite) -> Result<Self, Status> {
        let target = match (q.audience.as_str(), q.target_id) {
            ("SCHOOL", None) => (None, None),
            ("CLASS", Some(id)) => {
                let exists = sqlx::query_scalar::<_, i64>(
                    "SELECT id FROM school_classes WHERE id=$1 FOR KEY SHARE",
                )
                .bind(positive(id)?)
                .fetch_optional(&mut *db)
                .await
                .map_err(db_error)?
                .ok_or_else(missing)?;
                (Some(exists), None)
            }
            ("CLUB", Some(id)) => {
                let exists = sqlx::query_scalar::<_, i64>(
                    "SELECT id FROM school_clubs WHERE id=$1 FOR KEY SHARE",
                )
                .bind(positive(id)?)
                .fetch_optional(&mut *db)
                .await
                .map_err(db_error)?
                .ok_or_else(missing)?;
                (None, Some(exists))
            }
            _ => return Err(invalid()),
        };
        Ok(Self {
            title: text(&q.title, 120, false)?,
            body: text(&q.body, 8000, true)?,
            audience: &q.audience,
            class_id: target.0,
            club_id: target.1,
            published: q.published.ok_or_else(invalid)?,
            requires_acknowledgment: q.requires_acknowledgment.ok_or_else(invalid)?,
        })
    }
}

async fn insert_revision(
    db: &mut PgConnection,
    id: i64,
    revision: i64,
    actor: i64,
    request_id: Uuid,
    input: RevisionFields<'_>,
) -> Result<Announcement, Status> {
    let row: AnnouncementRow = sqlx::query_as(
        "INSERT INTO announcement_revisions
             (announcement_id,revision,actor_user_id,title,body,audience,class_id,club_id,published,requires_acknowledgment)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
         RETURNING announcement_id,revision,title,body,audience,coalesce(class_id,club_id),published,requires_acknowledgment,updated_at,NULL::timestamptz",
    )
    .bind(id).bind(revision).bind(actor).bind(input.title).bind(input.body).bind(input.audience)
    .bind(input.class_id).bind(input.club_id).bind(input.published).bind(input.requires_acknowledgment)
    .fetch_one(&mut *db).await.map_err(db_error)?;
    // 감사 로그에는 공지 본문을 복제하지 않는다.
    sqlx::query(
        "INSERT INTO audit_logs(request_id,actor_type,actor_user_id,event_type,action,resource_type,resource_id,result,data)
         VALUES($1,'USER',$2,'ADMINISTRATIVE','announcement.revision_saved','announcement',$3,'SUCCESS',$4)",
    )
    .bind(request_id.to_string()).bind(actor).bind(id.to_string())
    .bind(serde_json::json!({"revision": revision, "published": input.published}))
    .execute(db).await.map_err(db_error)?;
    Ok(message(row))
}

pub(super) async fn create(
    handler: &CommunicationsHandler,
    request: Request<AnnouncementWrite>,
) -> Reply<Announcement> {
    let request_id = telemetry::request_id(request.metadata());
    let (mut tx, actor) = handler
        .user(request.metadata(), Some(ANNOUNCEMENTS_MANAGE))
        .await?;
    let q = request.into_inner();
    if q.id.is_some() || q.expected_revision.is_some() {
        return Err(invalid());
    }
    let fields = RevisionFields::from(&mut tx, &q).await?;
    let id: i64 = sqlx::query_scalar("INSERT INTO announcements DEFAULT VALUES RETURNING id")
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    let announcement = insert_revision(&mut tx, id, 1, actor, request_id, fields).await?;
    finish(tx, announcement).await
}

pub(super) async fn update(
    handler: &CommunicationsHandler,
    request: Request<AnnouncementWrite>,
) -> Reply<Announcement> {
    let request_id = telemetry::request_id(request.metadata());
    let (mut tx, actor) = handler
        .user(request.metadata(), Some(ANNOUNCEMENTS_MANAGE))
        .await?;
    let q = request.into_inner();
    let id = positive(q.id.ok_or_else(invalid)?)?;
    let revision = positive(expected(q.expected_revision)?)?;
    let current: i64 =
        sqlx::query_scalar("SELECT revision FROM announcements WHERE id=$1 FOR NO KEY UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or_else(missing)?;
    if current != revision {
        return Err(conflict());
    }
    let fields = RevisionFields::from(&mut tx, &q).await?;
    let next: i64 = sqlx::query_scalar(
        "UPDATE announcements SET revision=revision+1 WHERE id=$1 RETURNING revision",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let announcement = insert_revision(&mut tx, id, next, actor, request_id, fields).await?;
    finish(tx, announcement).await
}

pub(super) async fn history(
    handler: &CommunicationsHandler,
    request: Request<AnnouncementRevisionPageRequest>,
) -> Reply<AnnouncementRevisionPage> {
    let (mut tx, _) = handler
        .user(request.metadata(), Some(ANNOUNCEMENTS_MANAGE))
        .await?;
    let q = request.into_inner();
    let id = positive(q.id)?;
    sqlx::query_scalar::<_, i64>("SELECT id FROM announcements WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    let limit = page_size(q.limit)?;
    let mut rows: Vec<AnnouncementRow> = sqlx::query_as(HISTORY)
        .bind(id)
        .bind(before(q.before_revision)?)
        .bind((limit + 1) as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next_before_revision = rows.last().filter(|_| more).map(|row| row.1);
    finish(
        tx,
        AnnouncementRevisionPage {
            items: rows.into_iter().map(message).collect(),
            next_before_revision,
        },
    )
    .await
}

pub(super) async fn acknowledge(
    handler: &CommunicationsHandler,
    request: Request<AcknowledgmentWrite>,
) -> Reply<()> {
    let (mut tx, actor) = handler.user(request.metadata(), None).await?;
    let q = request.into_inner();
    let id = positive(q.id)?;
    let revision = positive(q.revision)?;
    // 공지 현재 버전이 바뀌는 작업과 확인 기록을 직렬화하고, 대상은 잠금을 얻은 뒤 검사한다.
    sqlx::query_scalar::<_, i64>("SELECT id FROM announcements WHERE id=$1 FOR SHARE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    let announcement = current(&mut tx, actor, id, false).await?;
    if announcement.revision != revision {
        return Err(conflict());
    }
    if !announcement.requires_acknowledgment {
        return Err(Status::failed_precondition(
            "열람 확인이 필요한 공지가 아닙니다.",
        ));
    }
    sqlx::query("INSERT INTO announcement_acknowledgments(announcement_id,revision,user_id) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
        .bind(id).bind(revision).bind(actor).execute(&mut *tx).await.map_err(db_error)?;
    finish(tx, ()).await
}

pub(super) async fn list_acknowledgments(
    handler: &CommunicationsHandler,
    request: Request<AcknowledgmentPageRequest>,
) -> Reply<AcknowledgmentPage> {
    let (mut tx, _) = handler
        .user(request.metadata(), Some(ANNOUNCEMENTS_MANAGE))
        .await?;
    let q = request.into_inner();
    let id = positive(q.id)?;
    let limit = page_size(q.limit)?;
    let revision = sqlx::query_scalar::<_, i64>(
        "SELECT r.revision FROM announcements a JOIN announcement_revisions r
         ON r.announcement_id=a.id AND r.revision=coalesce($2,a.revision) WHERE a.id=$1",
    )
    .bind(id)
    .bind(q.revision.map(positive).transpose()?)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(missing)?;
    let mut rows: Vec<(i64, OffsetDateTime)> = sqlx::query_as(
        "SELECT user_id,acknowledged_at FROM announcement_acknowledgments
         WHERE announcement_id=$1 AND revision=$2 AND user_id>$3 ORDER BY user_id LIMIT $4",
    )
    .bind(id)
    .bind(revision)
    .bind(q.after_id.map(positive).transpose()?.unwrap_or(0))
    .bind((limit + 1) as i64)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next_after_id = rows.last().filter(|_| more).map(|row| row.0);
    let items = rows
        .into_iter()
        .map(|(user_id, at)| Acknowledgment {
            user_id,
            acknowledged_at_unix_seconds: at.unix_timestamp(),
        })
        .collect();
    finish(
        tx,
        AcknowledgmentPage {
            revision,
            items,
            next_after_id,
        },
    )
    .await
}
