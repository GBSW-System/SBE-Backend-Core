//! 서비스와 사용자별 외부 세션 ID를 코어 채팅방에 연결한다.

use super::*;
use crate::{rpc::bridge::ResolveRequest, school_bridge::delegation};

pub(super) const DELEGATION_SCOPE_HEADER: &str = "x-sbe-delegation-scope";

fn delegated_token(metadata: &MetadataMap) -> Result<&str, Status> {
    let token = metadata
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| {
            value.strip_prefix("sbe_dlg_").is_some_and(|suffix| {
                suffix.len() == 43
                    && suffix
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            })
        })
        .filter(|_| metadata.get_all("authorization").iter().count() == 1);
    token.ok_or_else(|| Status::unauthenticated("유효한 사용자 위임 토큰이 필요합니다."))
}

async fn authorize(
    handler: &ChatHandler,
    metadata: &MetadataMap,
    user_permission: Option<&str>,
) -> Result<(Tx, i64, i64, [u8; 32]), Status> {
    let token = delegated_token(metadata)?;
    let scope = metadata
        .get(DELEGATION_SCOPE_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|_| metadata.get_all(DELEGATION_SCOPE_HEADER).iter().count() == 1)
        .ok_or_else(|| Status::invalid_argument("위임 범위가 필요합니다."))?;
    let hash = service_token_hash(metadata)?;
    let mut tx = handler.db.pool().begin().await.map_err(db_error)?;
    let subject = delegation::resolve_with_permission(
        &mut tx,
        &hash,
        telemetry::request_id(metadata),
        &ResolveRequest {
            token: token.to_owned(),
            scope: scope.to_owned(),
            ..Default::default()
        },
        user_permission,
    )
    .await?;
    Ok((tx, subject.user_id, subject.service_id, hash))
}

async fn sender(
    handler: &ChatHandler,
    metadata: &MetadataMap,
    require_ai: bool,
) -> Result<(Tx, i64, ServiceCredential), Status> {
    let (mut tx, actor, _, hash) =
        authorize(handler, metadata, require_ai.then_some(AI_USE)).await?;
    let service = require_service_account(&mut tx, &hash, CHAT_SEND_SCOPE)
        .await
        .map_err(|status| match status.code() {
            Code::Unauthenticated => service_token_invalid(),
            Code::PermissionDenied => chat_error(status, "SERVICE_SCOPE_REQUIRED"),
            _ => status,
        })?;
    Ok((tx, actor, service))
}

pub(super) async fn rooms(
    db: &mut PgConnection,
    actor: i64,
    service: i64,
    before: Option<i64>,
    limit: usize,
) -> Result<Vec<RoomRow>, Status> {
    sqlx::query_as(
        "SELECT d.id, d.kind, d.title, d.owner_id, d.created_at, d.ai_folder_id,
                d.external_id, d.external_id_alias
         FROM chat_ai_folders f JOIN chat_rooms r ON r.ai_folder_id = f.id
         JOIN chat_room_details d ON d.id = r.id
         WHERE f.owner_id = $1 AND f.service_id = $2 AND r.external_id IS NOT NULL
         AND ($3::bigint IS NULL OR r.external_id < $3)
         ORDER BY r.external_id DESC LIMIT $4",
    )
    .bind(actor)
    .bind(service)
    .bind(before)
    .bind((limit + 1) as i64)
    .fetch_all(db)
    .await
    .map_err(db_error)
}

fn session_view(room: RoomRow) -> ServiceAiSession {
    let (room_id, _, title, _, created, folder_id, external_id, _) = room;
    ServiceAiSession {
        external_id: external_id.expect("service sessions have external IDs"),
        ai_folder_id: folder_id.expect("service sessions belong to a folder"),
        room_id,
        title,
        created_at_unix_seconds: created.unix_timestamp(),
    }
}

pub(super) async fn list(
    handler: &ChatHandler,
    req: Request<RoomPageRequest>,
) -> Reply<ServiceAiSessionPage> {
    let (mut tx, actor, service, _) = authorize(handler, req.metadata(), None).await?;
    let q = req.into_inner();
    let before = q.before_id.map(positive).transpose()?;
    let limit = page_size(q.limit)?;
    let rows = rooms(&mut tx, actor, service, before, limit).await?;
    let more = rows.len() > limit;
    let sessions: Vec<_> = rows.into_iter().take(limit).map(session_view).collect();
    let next_before_id = sessions
        .last()
        .filter(|_| more)
        .map(|item| item.external_id);
    finish(
        tx,
        ServiceAiSessionPage {
            sessions,
            next_before_id,
        },
    )
    .await
}

pub(super) async fn open(
    handler: &ChatHandler,
    req: Request<ServiceAiSessionRequest>,
) -> Reply<ServiceAiSession> {
    let (mut tx, actor, service, _) = authorize(handler, req.metadata(), None).await?;
    let q = req.into_inner();
    let external_id = positive(q.external_id)?;
    let collection_title = valid_title(&q.collection_title)?;
    let title = valid_title(&q.title)?;
    sqlx::query(
        "INSERT INTO chat_ai_folders (owner_id, title, service_id)
         SELECT $1, $2, $3
         WHERE NOT EXISTS (SELECT FROM chat_ai_folders WHERE owner_id = $1 AND service_id = $3)
         ON CONFLICT (owner_id, service_id) WHERE service_id IS NOT NULL DO NOTHING",
    )
    .bind(actor)
    .bind(collection_title)
    .bind(service)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    let folder_id: i64 = sqlx::query_scalar(
        "SELECT id FROM chat_ai_folders WHERE owner_id = $1 AND service_id = $2 FOR KEY SHARE",
    )
    .bind(actor)
    .bind(service)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "INSERT INTO chat_rooms (kind, owner_id, title, ai_folder_id, external_id)
         SELECT 'AI', $1, $2, $3, $4
         WHERE NOT EXISTS (SELECT FROM chat_rooms WHERE ai_folder_id = $3 AND external_id = $4)
         ON CONFLICT (ai_folder_id, external_id) WHERE external_id IS NOT NULL DO NOTHING",
    )
    .bind(actor)
    .bind(title)
    .bind(folder_id)
    .bind(external_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    // A concurrent insert is visible in this new statement once the unique-key wait finishes.
    let room = sqlx::query_as(
        "SELECT d.id, d.kind, d.title, d.owner_id, d.created_at, d.ai_folder_id,
                d.external_id, d.external_id_alias
         FROM chat_rooms r JOIN chat_room_details d ON d.id = r.id
         WHERE r.ai_folder_id = $1 AND r.external_id = $2",
    )
    .bind(folder_id)
    .bind(external_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    finish(tx, session_view(room)).await
}

async fn room_id(
    db: &mut PgConnection,
    actor: i64,
    service: i64,
    external_id: i64,
) -> Result<i64, Status> {
    sqlx::query_scalar(
        "SELECT r.id FROM chat_ai_folders f JOIN chat_rooms r ON r.ai_folder_id = f.id
         WHERE f.owner_id = $1 AND f.service_id = $2 AND r.external_id = $3",
    )
    .bind(actor)
    .bind(service)
    .bind(positive(external_id)?)
    .fetch_optional(db)
    .await
    .map_err(db_error)?
    .ok_or_else(missing)
}

pub(super) async fn messages(
    handler: &ChatHandler,
    req: Request<MessagePageRequest>,
) -> Reply<MessagePage> {
    let (mut tx, actor, service, _) = authorize(handler, req.metadata(), None).await?;
    let mut q = req.into_inner();
    q.room_id = room_id(&mut tx, actor, service, q.room_id).await?;
    message_page(tx, actor, q).await
}

pub(super) async fn begin(
    handler: &ChatHandler,
    req: Request<SendMessageRequest>,
) -> Reply<AiTurn> {
    let (mut tx, actor, service) = sender(handler, req.metadata(), true).await?;
    let mut q = req.into_inner();
    q.room_id = room_id(&mut tx, actor, service.service_id, q.room_id).await?;
    ai::begin_turn(tx, actor, service, q).await
}

pub(super) async fn complete(
    handler: &ChatHandler,
    req: Request<FinishAiTurnRequest>,
) -> Reply<AiTurnResult> {
    let (mut tx, actor, service) = sender(handler, req.metadata(), true).await?;
    let mut q = req.into_inner();
    q.room_id = room_id(&mut tx, actor, service.service_id, q.room_id).await?;
    ai::complete_turn(tx, actor, service, q).await
}

pub(super) async fn cancel(handler: &ChatHandler, req: Request<AiTurnTarget>) -> Reply<()> {
    let (mut tx, actor, service) = sender(handler, req.metadata(), false).await?;
    let mut q = req.into_inner();
    q.room_id = room_id(&mut tx, actor, service.service_id, q.room_id).await?;
    ai::cancel_turn(tx, actor, service, q).await
}

pub(super) async fn authorize_completion(handler: &ChatHandler, req: Request<()>) -> Reply<()> {
    let (mut tx, actor, _) = sender(handler, req.metadata(), true).await?;
    ai::charge_attempt(&mut tx, actor).await?;
    finish(tx, ()).await
}
