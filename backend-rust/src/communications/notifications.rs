//! 등록된 서비스 알림의 발송 범위를 확인하고 수신자 전용 받은 알림함을 제공한다.

use super::*;
use crate::school_services::{record, require_service};
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;

const SEND: &str = "notifications.send";
const MAX_TYPES_PER_SERVICE: i64 = 32;
const MAX_DAILY_SENDS: i32 = 1000;

fn type_code(value: &str) -> Result<&str, Status> {
    if value.len() <= 64
        && value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
    {
        Ok(value)
    } else {
        Err(invalid())
    }
}

fn identifier(value: &str) -> Result<&str, Status> {
    if value.len() <= 96
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
    {
        Ok(value)
    } else {
        Err(invalid())
    }
}

type TypeRow = (String, String, bool, String, i64);

fn rendered_type((type_code, label, active, recipients, revision): TypeRow) -> NotificationType {
    NotificationType {
        type_code,
        label,
        active,
        recipients,
        revision,
    }
}

async fn check_recipient(
    db: &mut PgConnection,
    target: i64,
    service: i64,
    recipients: &str,
) -> Result<(), Status> {
    let allowed = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (
             SELECT 1 FROM users u LEFT JOIN user_preferences up ON up.user_id=u.id
             WHERE u.id=$1 AND u.status='ACTIVE' AND coalesce(up.notification_enabled, true)
               AND ($2 = 'ACTIVE_USERS' OR EXISTS (
                   SELECT 1 FROM service_roster_scopes s
                   WHERE s.service_id=$3 AND s.class_id=sbe_notice_current_class(u.id))))",
    )
    .bind(target)
    .bind(recipients)
    .bind(service)
    .fetch_one(db)
    .await
    .map_err(db_error)?;
    if allowed {
        Ok(())
    } else {
        Err(Status::permission_denied("허용된 알림 수신자가 아닙니다."))
    }
}

pub(super) async fn send(
    handler: &CommunicationsHandler,
    request: Request<SendNotificationRequest>,
) -> Reply<NotificationId> {
    let hash = bearer_hash(request.metadata())?;
    let input = request.into_inner();
    let target = positive(input.recipient_user_id)?;
    let category = type_code(&input.type_code)?;
    let resource = identifier(&input.resource_id)?;
    let dedup = identifier(&input.idempotency_key)?;
    let mut tx = handler.transaction().await?;
    let service = require_service(&mut tx, &hash, SEND).await?;
    let (_, label, _, recipients, revision): TypeRow = sqlx::query_as(
        "SELECT type_code,label,is_active,recipients,revision FROM notification_types
         WHERE service_id=$1 AND type_code=$2 AND is_active FOR SHARE",
    )
    .bind(service)
    .bind(category)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| Status::permission_denied("허용된 알림 유형이 아닙니다."))?;

    // 이미 처리한 요청은 수신 설정이 바뀌어도 추가 발송 없이 기존 결과를 돌려준다.
    if let Some(id) = resolve_existing(&mut tx, service, dedup, target, category, resource).await? {
        return finish(tx, NotificationId { id }).await;
    }
    check_recipient(&mut tx, target, service, &recipients).await?;
    let id: Option<i64> = sqlx::query_scalar(
        "INSERT INTO notifications(service_id,type_code,recipient_user_id,resource_id,idempotency_key,label,policy_revision)
         VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(service_id,idempotency_key) DO NOTHING RETURNING id",
    )
    .bind(service)
    .bind(category)
    .bind(target)
    .bind(resource)
    .bind(dedup)
    .bind(label)
    .bind(revision)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if let Some(id) = id {
        let charged = sqlx::query(
            "INSERT INTO notification_send_usage AS u(service_id,use_day,send_count)
             VALUES($1,(statement_timestamp() AT TIME ZONE 'Asia/Seoul')::date,1)
             ON CONFLICT (service_id) DO UPDATE SET use_day=excluded.use_day,
                 send_count=CASE WHEN u.use_day<excluded.use_day THEN 1 ELSE u.send_count+1 END
             WHERE u.use_day<excluded.use_day OR (u.use_day=excluded.use_day AND u.send_count<$2)",
        )
        .bind(service)
        .bind(MAX_DAILY_SENDS)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        if charged.rows_affected() == 0 {
            return Err(Status::resource_exhausted(
                "서비스의 하루 알림 한도를 넘었습니다.",
            ));
        }
        return finish(tx, NotificationId { id }).await;
    }

    // 유니크 충돌을 기다렸다가 새 스냅샷에서 먼저 커밋된 요청과 같은지 검사한다.
    let id = resolve_existing(&mut tx, service, dedup, target, category, resource)
        .await?
        .ok_or_else(conflict)?;
    finish(tx, NotificationId { id }).await
}

async fn resolve_existing(
    db: &mut PgConnection,
    service: i64,
    key: &str,
    target: i64,
    category: &str,
    resource: &str,
) -> Result<Option<i64>, Status> {
    let existing: Option<(i64, i64, String, String)> =
        sqlx::query_as("SELECT id,recipient_user_id,type_code,resource_id FROM notifications WHERE service_id=$1 AND idempotency_key=$2")
            .bind(service).bind(key).fetch_optional(db).await.map_err(db_error)?;
    match existing {
        Some((id, recipient, kind, source))
            if recipient == target && kind == category && source == resource =>
        {
            Ok(Some(id))
        }
        Some(_) => Err(conflict()),
        None => Ok(None),
    }
}

type NotificationRow = (
    i64,
    i64,
    String,
    String,
    String,
    OffsetDateTime,
    Option<OffsetDateTime>,
);

pub(super) async fn list(
    handler: &CommunicationsHandler,
    request: Request<NotificationPageRequest>,
) -> Reply<NotificationPage> {
    let (mut tx, actor) = handler.user(request.metadata(), None).await?;
    let q = request.into_inner();
    let limit = page_size(q.limit)?;
    let mut rows: Vec<NotificationRow> = sqlx::query_as(
        "SELECT id,service_id,type_code,resource_id,label,created_at,read_at
         FROM notifications WHERE recipient_user_id=$1 AND ($2::bigint IS NULL OR id<$2)
           AND (NOT $3 OR read_at IS NULL) ORDER BY id DESC LIMIT $4",
    )
    .bind(actor)
    .bind(before(q.before_id)?)
    .bind(q.unread)
    .bind((limit + 1) as i64)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next_before_id = rows.last().filter(|_| more).map(|row| row.0);
    let items = rows
        .into_iter()
        .map(
            |(id, service_id, type_code, resource_id, label, created_at, read_at)| Notification {
                id,
                service_id,
                type_code,
                resource_id,
                label,
                created_at_unix_seconds: created_at.unix_timestamp(),
                read_at_unix_seconds: read_at.map(|time| time.unix_timestamp()),
            },
        )
        .collect();
    finish(
        tx,
        NotificationPage {
            items,
            next_before_id,
        },
    )
    .await
}

pub(super) async fn count(
    handler: &CommunicationsHandler,
    request: Request<()>,
) -> Reply<UnreadCount> {
    let (mut tx, actor) = handler.user(request.metadata(), None).await?;
    let count = sqlx::query_scalar(
        "SELECT count(*) FROM notifications WHERE recipient_user_id=$1 AND read_at IS NULL",
    )
    .bind(actor)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    finish(tx, UnreadCount { count }).await
}

pub(super) async fn read(
    handler: &CommunicationsHandler,
    request: Request<NotificationId>,
) -> Reply<()> {
    let (mut tx, actor) = handler.user(request.metadata(), None).await?;
    let updated = sqlx::query(
        "UPDATE notifications SET read_at=coalesce(read_at,statement_timestamp()) WHERE recipient_user_id=$1 AND id=$2",
    )
    .bind(actor).bind(positive(request.into_inner().id)?).execute(&mut *tx).await.map_err(db_error)?;
    if updated.rows_affected() == 0 {
        return Err(missing());
    }
    finish(tx, ()).await
}

pub(super) async fn list_types(
    handler: &CommunicationsHandler,
    request: Request<NotificationTypePageRequest>,
) -> Reply<NotificationTypePage> {
    let (mut tx, _) = handler
        .user(request.metadata(), Some(SERVICE_MANAGE))
        .await?;
    let service = positive(request.into_inner().service_id)?;
    sqlx::query_scalar::<_, i64>("SELECT id FROM services WHERE id=$1")
        .bind(service)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    let rows: Vec<TypeRow> = sqlx::query_as(
        "SELECT type_code,label,is_active,recipients,revision FROM notification_types WHERE service_id=$1 ORDER BY type_code",
    )
    .bind(service).fetch_all(&mut *tx).await.map_err(db_error)?;
    finish(
        tx,
        NotificationTypePage {
            items: rows.into_iter().map(rendered_type).collect(),
        },
    )
    .await
}

pub(super) async fn save_type(
    handler: &CommunicationsHandler,
    request: Request<NotificationTypeWrite>,
) -> Reply<NotificationType> {
    let request_id = telemetry::request_id(request.metadata());
    let (mut tx, actor) = handler
        .user(request.metadata(), Some(SERVICE_MANAGE))
        .await?;
    let q = request.into_inner();
    let code = type_code(&q.type_code)?;
    let label = text(&q.label, 120, false)?;
    let service = positive(q.service_id)?;
    let active = q.active.ok_or_else(invalid)?;
    let revision = expected(q.expected_revision)?;
    let recipients = match q.recipients.as_str() {
        "ACTIVE_USERS" | "SCOPED_STUDENTS" => q.recipients.as_str(),
        _ => return Err(invalid()),
    };
    // 서비스 관리와 범위 변경 중 정책 등록의 한도를 한 트랜잭션으로 유지한다.
    sqlx::query_scalar::<_, i64>("SELECT id FROM services WHERE id=$1 FOR NO KEY UPDATE")
        .bind(service)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;

    let updated: Option<TypeRow> = if revision == 0 {
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM notification_types WHERE service_id=$1")
                .bind(service)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
        if count >= MAX_TYPES_PER_SERVICE {
            return Err(Status::resource_exhausted(
                "서비스의 알림 유형 한도를 넘었습니다.",
            ));
        }
        sqlx::query_as(
            "INSERT INTO notification_types(service_id,type_code,label,is_active,recipients,revision)
             VALUES($1,$2,$3,$4,$5,1) ON CONFLICT DO NOTHING RETURNING type_code,label,is_active,recipients,revision",
        )
        .bind(service).bind(code).bind(label).bind(active).bind(recipients)
        .fetch_optional(&mut *tx).await.map_err(db_error)?
    } else {
        sqlx::query_as(
            "UPDATE notification_types SET label=$3,is_active=$4,recipients=$5,revision=revision+1
             WHERE service_id=$1 AND type_code=$2 AND revision=$6 RETURNING type_code,label,is_active,recipients,revision",
        )
        .bind(service).bind(code).bind(label).bind(active).bind(recipients).bind(revision)
        .fetch_optional(&mut *tx).await.map_err(db_error)?
    };
    let updated = rendered_type(updated.ok_or_else(conflict)?);
    record(&mut tx, actor, request_id, service, "notification.type_saved",
           json!({"typeCode": code, "revision": updated.revision, "active": active, "recipients": recipients})).await?;
    finish(tx, updated).await
}
