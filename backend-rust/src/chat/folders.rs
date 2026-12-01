//! 사용자별 AI 폴더를 관리한다. 각 폴더의 AI 세션은 개별 채팅방과 메시지 이력을 갖는다.

use super::{
    AiFolder, AiFolderPage, AiFolderPageRequest, AiRoomRequest, ChatHandler, CreateAiFolderRequest,
    OffsetDateTime, PgConnection, Reply, Request, Room, RoomPage, RoomPageRequest, Status,
    db_error, finish, page_size, positive, room, room_page, service_ai, valid_title,
};

fn folder(row: (i64, String, OffsetDateTime)) -> AiFolder {
    let (id, title, created_at) = row;
    AiFolder {
        id,
        title,
        created_at_unix_seconds: created_at.unix_timestamp(),
    }
}

/// 폴더를 읽거나 세션을 만들기 전에 호출자가 소유한 폴더인지 확인한다.
async fn owned_folder(db: &mut PgConnection, actor: i64, folder_id: i64) -> Result<i64, Status> {
    sqlx::query_scalar(
        "SELECT id FROM chat_ai_folders WHERE id = $1 AND owner_id = $2 AND service_id IS NULL FOR KEY SHARE",
    )
    .bind(positive(folder_id)?)
    .bind(actor)
    .fetch_optional(db)
    .await
    .map_err(db_error)?
    .ok_or_else(|| Status::not_found("AI 폴더를 찾을 수 없습니다."))
}

/// 폴더 번호를 보내지 않는 기존 호출은 사용자당 하나인 기본 폴더를 쓴다.
async fn default_folder(db: &mut PgConnection, actor: i64) -> Result<i64, Status> {
    sqlx::query(
        "INSERT INTO chat_ai_folders (owner_id, title, is_default)
         SELECT $1, '기본 폴더', true
         WHERE NOT EXISTS (SELECT FROM chat_ai_folders WHERE owner_id = $1 AND is_default)
         ON CONFLICT (owner_id) WHERE is_default DO NOTHING",
    )
    .bind(actor)
    .execute(&mut *db)
    .await
    .map_err(db_error)?;
    // 동시 생성이 먼저 커밋된 경우 별도의 SQL 문에서 같은 폴더를 읽는다.
    sqlx::query_scalar(
        "SELECT id FROM chat_ai_folders WHERE owner_id = $1 AND is_default FOR KEY SHARE",
    )
    .bind(actor)
    .fetch_one(db)
    .await
    .map_err(db_error)
}

pub(super) async fn create_folder(
    handler: &ChatHandler,
    req: Request<CreateAiFolderRequest>,
) -> Reply<AiFolder> {
    let (mut tx, actor) = handler.session(req.metadata(), true).await?;
    let q = req.into_inner();
    let title = valid_title(&q.title)?;
    let created = sqlx::query_as(
        "INSERT INTO chat_ai_folders (owner_id, title) VALUES ($1, $2)
         RETURNING id, title, created_at",
    )
    .bind(actor)
    .bind(title)
    .fetch_one(&mut *tx)
    .await
    .map(folder)
    .map_err(db_error)?;
    finish(tx, created).await
}

pub(super) async fn list_folders(
    handler: &ChatHandler,
    req: Request<RoomPageRequest>,
) -> Reply<AiFolderPage> {
    let (mut tx, actor) = handler.session(req.metadata(), false).await?;
    let q = req.into_inner();
    let before = q.before_id;
    let limit = page_size(q.limit)?;
    let mut rows: Vec<_> = sqlx::query_as(
        "SELECT id, title, created_at FROM (
            SELECT id, title, created_at FROM chat_ai_folders WHERE owner_id = $1 AND service_id IS NULL
            UNION ALL
            SELECT v.folder_id, v.title, u.created_at FROM chat_ai_collection_views v
            CROSS JOIN users u WHERE u.id = $1
         ) folders WHERE ($2::bigint IS NULL OR id < $2) ORDER BY id DESC LIMIT $3",
    )
    .bind(actor)
    .bind(before)
    .bind((limit + 1) as i64)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let folders: Vec<_> = rows.into_iter().map(folder).collect();
    let next_before_id = folders.last().filter(|_| more).map(|item| item.id);
    finish(
        tx,
        AiFolderPage {
            folders,
            next_before_id,
        },
    )
    .await
}

pub(super) async fn list_sessions(
    handler: &ChatHandler,
    req: Request<AiFolderPageRequest>,
) -> Reply<RoomPage> {
    let (mut tx, actor) = handler.session(req.metadata(), false).await?;
    let q = req.into_inner();
    let before = q.before_id.map(positive).transpose()?;
    let limit = page_size(q.limit)?;
    if q.folder_id <= 0 {
        let service = sqlx::query_as::<_, (Option<i64>,)>(
            "SELECT s.id FROM chat_ai_collection_views v LEFT JOIN services s ON s.code = v.service_code
             WHERE v.folder_id = $1",
        )
        .bind(q.folder_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| Status::invalid_argument("AI 폴더 번호가 유효하지 않습니다."))?;
        let rows = match service.0 {
            Some(service) => service_ai::rooms(&mut tx, actor, service, before, limit).await?,
            None => Vec::new(),
        };
        let mut page = room_page(rows, limit);
        if page.next_before_id.is_some() {
            page.next_before_id = page.rooms.last().and_then(|entry| entry.external_id);
        }
        return finish(tx, page).await;
    }
    let folder_id = owned_folder(&mut tx, actor, q.folder_id).await?;
    let rooms = sqlx::query_as(
        "SELECT id, kind, title, owner_id, created_at, ai_folder_id, external_id, external_id_alias FROM chat_room_details
         WHERE kind = 'AI' AND ai_folder_id = $1 AND owner_id = $2
         AND ($3::bigint IS NULL OR id < $3) ORDER BY id DESC LIMIT $4",
    )
    .bind(folder_id)
    .bind(actor)
    .bind(before)
    .bind((limit + 1) as i64)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    finish(tx, room_page(rooms, limit)).await
}

pub(super) async fn create_session(
    handler: &ChatHandler,
    req: Request<AiRoomRequest>,
) -> Reply<Room> {
    let (mut tx, actor) = handler.session(req.metadata(), true).await?;
    let q = req.into_inner();
    let title = if q.title.trim().is_empty() {
        "AI 채팅"
    } else {
        valid_title(&q.title)?
    };
    let folder_id = match q.folder_id {
        Some(folder_id) => owned_folder(&mut tx, actor, folder_id).await?,
        None => default_folder(&mut tx, actor).await?,
    };
    let value = sqlx::query_as(
        "INSERT INTO chat_rooms (kind, owner_id, title, ai_folder_id) VALUES ('AI', $1, $2, $3)
         RETURNING id, kind, title, owner_id, created_at, ai_folder_id, external_id, NULL::text",
    )
    .bind(actor)
    .bind(title)
    .bind(folder_id)
    .fetch_one(&mut *tx)
    .await
    .map(room)
    .map_err(db_error)?;
    finish(tx, value).await
}
