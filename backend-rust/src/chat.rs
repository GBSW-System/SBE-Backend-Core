//! 로그인 세션으로 채팅방 접근을 확인하고 방·멤버·메시지를 PostgreSQL에 저장한다.

use crate::{
    database::Database,
    rpc::chat::{chat_server::Chat as ChatRpc, *},
    school_services::{CHAT_SEND_SCOPE, ServiceCredential, require_service_account},
    security_support::{bearer_hash, global_actor},
    telemetry,
};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Postgres, Transaction};
use time::OffsetDateTime;
use tonic::{
    Code, Request, Response, Status,
    metadata::{MetadataMap, MetadataValue},
};

mod ai;
mod folders;
mod service_ai;
#[cfg(test)]
mod tests;

const AI_USE: &str = "core.chat.ai.use";
const SERVICE_TOKEN_HEADER: &str = "x-sbe-service-token";
const CHAT_ERROR_HEADER: &str = "x-sbe-chat-error";
const MAX_GROUP_SIZE: usize = 100;
const MAX_MESSAGE_CHARS: usize = 4000;
const DEFAULT_PAGE_SIZE: i32 = 20;
const MAX_PAGE_SIZE: i32 = 50;

/// gRPC 게이트웨이의 사용자 요청을 처리하는 내부 채팅 서비스다.
pub(crate) struct ChatHandler {
    db: Database,
}

type Tx = Transaction<'static, Postgres>;
type Reply<T> = Result<Response<T>, Status>;
type RoomRow = (
    i64,
    String,
    String,
    Option<i64>,
    OffsetDateTime,
    Option<i64>,
    Option<i64>,
    Option<String>,
);
type MessageRow = (i64, i64, Option<i64>, String, String, OffsetDateTime);

impl ChatHandler {
    pub(crate) fn new(db: Database) -> Self {
        Self { db }
    }

    /// 세션의 활성 사용자 ID를 가져오고 커밋까지 계정과 세션을 잠근다.
    async fn session(&self, metadata: &MetadataMap, require_ai: bool) -> Result<(Tx, i64), Status> {
        let hash = bearer_hash(metadata)?;
        let mut tx = self.db.pool().begin().await.map_err(db_error)?;
        let (actor, allowed) =
            global_actor(&mut tx, &hash, if require_ai { AI_USE } else { "" }).await?;
        if require_ai && !allowed {
            return Err(Status::permission_denied("AI 채팅 사용 권한이 필요합니다."));
        }
        Ok((tx, actor))
    }

    /// AI 응답을 처리할 때 사용자와 서비스를 확인하고 커밋까지 두 자격의 공유 잠금을 유지한다.
    async fn sender(
        &self,
        metadata: &MetadataMap,
        require_ai: bool,
    ) -> Result<(Tx, i64, ServiceCredential), Status> {
        let (mut tx, actor) = self.session(metadata, require_ai).await?;
        let hash = service_token_hash(metadata)?;
        let service = require_service_account(&mut tx, &hash, CHAT_SEND_SCOPE)
            .await
            .map_err(|status| match status.code() {
                Code::Unauthenticated => service_token_invalid(),
                Code::PermissionDenied => chat_error(status, "SERVICE_SCOPE_REQUIRED"),
                _ => status,
            })?;
        Ok((tx, actor, service))
    }
}

/// 토큰을 해시하기 전에 헤더가 정확히 하나인지와 공백이 없는지 확인한다.
fn service_token_hash(metadata: &MetadataMap) -> Result<[u8; 32], Status> {
    let values = metadata.get_all(SERVICE_TOKEN_HEADER);
    let mut values = values.iter();
    let token = values
        .next()
        .and_then(|value| value.to_str().ok())
        .filter(|token| {
            !token.is_empty()
                && token.len() <= 1024
                && token
                    .bytes()
                    .all(|byte| byte.is_ascii_graphic() && byte != b',')
        });
    match (token, values.next()) {
        (Some(token), None) => Ok(Sha256::digest(token.as_bytes()).into()),
        _ => Err(service_token_invalid()),
    }
}

fn service_token_invalid() -> Status {
    chat_error(
        Status::unauthenticated("유효한 서비스 자격 증명이 필요합니다."),
        "SERVICE_TOKEN_INVALID",
    )
}

fn chat_error(mut status: Status, code: &'static str) -> Status {
    status
        .metadata_mut()
        .insert(CHAT_ERROR_HEADER, MetadataValue::from_static(code));
    status
}

/// 게이트웨이가 응답하지 못한 뒤 남은 임시 질문을 주기적으로 지운다.
pub(crate) async fn prune_expired(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM chat_ai_pending WHERE room_id IN (
             SELECT room_id FROM chat_ai_pending WHERE expires_at <= statement_timestamp()
             ORDER BY expires_at LIMIT 500 FOR UPDATE SKIP LOCKED
         )",
    )
    .execute(pool)
    .await?;
    Ok(())
}

fn db_error(error: sqlx::Error) -> Status {
    match error.as_database_error().and_then(|e| e.code()).as_deref() {
        Some("40001" | "40P01") => {
            Status::aborted("동시에 채팅 데이터가 변경되었습니다. 다시 시도하세요.")
        }
        Some("23503") => missing(),
        _ => {
            telemetry::log_db_error("chat", None, None, &error);
            Status::internal("채팅 데이터를 처리하지 못했습니다.")
        }
    }
}

fn missing() -> Status {
    Status::not_found("채팅방이나 사용자를 찾을 수 없습니다.")
}

fn positive(value: i64) -> Result<i64, Status> {
    if value <= 0 {
        return Err(Status::invalid_argument("식별자는 양수여야 합니다."));
    }
    Ok(value)
}

fn page_size(value: Option<i32>) -> Result<usize, Status> {
    let limit = value.unwrap_or(DEFAULT_PAGE_SIZE);
    if !(1..=MAX_PAGE_SIZE).contains(&limit) {
        return Err(Status::invalid_argument("페이지 크기는 1~50이어야 합니다."));
    }
    Ok(limit as usize)
}

fn valid_title(value: &str) -> Result<&str, Status> {
    let title = value.trim();
    if title.is_empty() || title.chars().count() > 100 || title.chars().any(char::is_control) {
        return Err(Status::invalid_argument(
            "채팅방 이름은 1~100자여야 합니다.",
        ));
    }
    Ok(title)
}

fn validate_content(value: &str) -> Result<(), Status> {
    if value.trim().is_empty()
        || value.chars().count() > MAX_MESSAGE_CHARS
        || value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(Status::invalid_argument(
            "채팅 메시지는 1~4000자여야 합니다.",
        ));
    }
    Ok(())
}

fn room(row: RoomRow) -> Room {
    let (id, kind, title, owner_id, created_at, ai_folder_id, external_id, external_id_alias) = row;
    let kind = match kind.as_str() {
        "DIRECT" => RoomKind::Direct,
        "GLOBAL" => RoomKind::Global,
        "GROUP" => RoomKind::Group,
        _ => RoomKind::Ai,
    };
    Room {
        id,
        kind: kind as i32,
        title,
        owner_id,
        created_at_unix_seconds: created_at.unix_timestamp(),
        ai_folder_id,
        external_id,
        external_id_alias,
    }
}

fn room_page(rows: Vec<RoomRow>, limit: usize) -> RoomPage {
    let more = rows.len() > limit;
    let rooms: Vec<_> = rows.into_iter().take(limit).map(room).collect();
    let next_before_id = rooms.last().filter(|_| more).map(|room| room.id);
    RoomPage {
        rooms,
        next_before_id,
    }
}

fn message(row: MessageRow) -> Message {
    let (id, room_id, sender_user_id, author, content, created_at) = row;
    let author = match author.as_str() {
        "USER" => MessageAuthor::User,
        _ => MessageAuthor::Assistant,
    };
    Message {
        id,
        room_id,
        sender_user_id,
        author: author as i32,
        content,
        created_at_unix_seconds: created_at.unix_timestamp(),
    }
}

async fn finish<T>(tx: Tx, value: T) -> Reply<T> {
    tx.commit().await.map_err(db_error)?;
    Ok(Response::new(value))
}

macro_rules! room_access {
    () => {
        "(r.kind = 'GLOBAL' OR r.owner_id = $2 OR r.direct_low_id = $2 OR r.direct_high_id = $2
          OR EXISTS (SELECT FROM chat_group_members gm WHERE gm.room_id = r.id AND gm.user_id = $2))"
    };
}

/// 먼저 참가 여부로 없는 방과 남의 방을 함께 거른다. 방 잠금 후 새 스냅샷에서 참가 여부를 다시 확인한다.
/// 멤버 제거·메시지 저장이 이 잠금을 공유하므로 제거된 멤버는 새 읽기나 쓰기를 할 수 없다.
async fn accessible_room(
    db: &mut PgConnection,
    room_id: i64,
    actor: i64,
    write: bool,
) -> Result<(String, Option<i64>), Status> {
    positive(room_id)?;
    let query = if write {
        concat!(
            "SELECT r.kind, r.owner_id FROM chat_rooms r WHERE r.id = $1 AND ",
            room_access!(),
            " FOR NO KEY UPDATE OF r"
        )
    } else {
        concat!(
            "SELECT r.kind, r.owner_id FROM chat_rooms r WHERE r.id = $1 AND ",
            room_access!(),
            " FOR SHARE OF r"
        )
    };
    let room: (String, Option<i64>) = sqlx::query_as(query)
        .bind(room_id)
        .bind(actor)
        .fetch_optional(&mut *db)
        .await
        .map_err(db_error)?
        .ok_or_else(missing)?;
    if room.0 != "GROUP" || room.1 == Some(actor) {
        return Ok(room);
    }
    let allowed = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT FROM chat_group_members WHERE room_id = $1 AND user_id = $2)",
    )
    .bind(room_id)
    .bind(actor)
    .fetch_one(&mut *db)
    .await
    .map_err(db_error)?;
    if !allowed {
        return Err(missing());
    }
    Ok(room)
}

async fn message_page(mut tx: Tx, actor: i64, q: MessagePageRequest) -> Reply<MessagePage> {
    let before = q.before_id.map(positive).transpose()?;
    let after = q.after_id;
    if after.is_some_and(|id| id < 0) {
        return Err(Status::invalid_argument("afterId은 0 이상이어야 합니다."));
    }
    if before.is_some() && after.is_some() {
        return Err(Status::invalid_argument(
            "조회 커서는 하나만 지정할 수 있습니다.",
        ));
    }
    let limit = page_size(q.limit)?;
    accessible_room(&mut tx, q.room_id, actor, false).await?;
    let query = if after.is_some() {
        "SELECT id, room_id, sender_user_id, author, content, created_at FROM chat_messages
         WHERE room_id = $1 AND id > $2 ORDER BY id ASC LIMIT $3"
    } else {
        "SELECT id, room_id, sender_user_id, author, content, created_at FROM chat_messages
         WHERE room_id = $1 AND ($2::bigint IS NULL OR id < $2) ORDER BY id DESC LIMIT $3"
    };
    let mut messages: Vec<_> = sqlx::query_as(query)
        .bind(q.room_id)
        .bind(after.or(before))
        .bind((limit + 1) as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(message)
        .collect();
    let more = messages.len() > limit;
    messages.truncate(limit);
    if after.is_none() {
        messages.reverse();
    }
    let next_before_id = messages
        .first()
        .filter(|_| after.is_none() && more)
        .map(|m| m.id);
    let next_after_id = messages
        .last()
        .map(|m| m.id)
        .or(after)
        .or_else(|| before.is_none().then_some(0));
    finish(
        tx,
        MessagePage {
            messages,
            next_before_id,
            next_after_id,
        },
    )
    .await
}

async fn own_group(db: &mut PgConnection, room_id: i64, actor: i64) -> Result<(), Status> {
    let (kind, owner) = accessible_room(db, room_id, actor, true).await?;
    if kind != "GROUP" {
        return Err(Status::failed_precondition(
            "그룹 채팅방만 멤버를 변경할 수 있습니다.",
        ));
    }
    if owner != Some(actor) {
        return Err(Status::permission_denied(
            "채팅방 소유자만 멤버를 변경할 수 있습니다.",
        ));
    }
    Ok(())
}

async fn require_active(db: &mut PgConnection, user_ids: &[i64]) -> Result<(), Status> {
    let active = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM users WHERE id = ANY($1) AND status = 'ACTIVE' ORDER BY id FOR SHARE",
    )
    .bind(user_ids)
    .fetch_all(db)
    .await
    .map_err(db_error)?;
    if active.len() != user_ids.len() {
        return Err(missing());
    }
    Ok(())
}

async fn create_group_room(db: &mut PgConnection, owner: i64, title: &str) -> Result<Room, Status> {
    sqlx::query_as(
        "INSERT INTO chat_rooms (kind, title, owner_id) VALUES ('GROUP', $1, $2)
         RETURNING id, kind, title, owner_id, created_at, ai_folder_id, external_id, NULL::text",
    )
    .bind(title)
    .bind(owner)
    .fetch_one(db)
    .await
    .map(room)
    .map_err(db_error)
}

/// 호출자는 방의 쓰기 잠금을 먼저 얻는다. 같은 방의 ID는 저장 확정 순서대로 발행된다.
async fn insert_message(
    db: &mut PgConnection,
    room_id: i64,
    kind: &str,
    sender: Option<i64>,
    content: &str,
) -> Result<Message, Status> {
    let author = if sender.is_some() {
        "USER"
    } else {
        "ASSISTANT"
    };
    sqlx::query_as(
        "INSERT INTO chat_messages (room_id, room_kind, sender_user_id, author, content)
         VALUES ($1, $2, $3, $4, $5) RETURNING id, room_id, sender_user_id, author, content, created_at"
    )
    .bind(room_id)
    .bind(kind)
    .bind(sender)
    .bind(author)
    .bind(content)
    .fetch_one(db)
    .await
    .map(message)
    .map_err(db_error)
}

#[tonic::async_trait]
impl ChatRpc for ChatHandler {
    async fn list_rooms(&self, req: Request<RoomPageRequest>) -> Reply<RoomPage> {
        let (mut tx, actor) = self.session(req.metadata(), false).await?;
        let q = req.into_inner();
        let before = q.before_id.map(positive).transpose()?;
        let limit = page_size(q.limit)?;
        let rooms = sqlx::query_as(
            "WITH visible AS (
                SELECT id FROM chat_rooms WHERE kind = 'GLOBAL'
                UNION ALL SELECT id FROM chat_rooms WHERE owner_id = $2
                UNION ALL SELECT id FROM chat_rooms WHERE kind = 'DIRECT' AND direct_low_id = $2
                UNION ALL SELECT id FROM chat_rooms WHERE kind = 'DIRECT' AND direct_high_id = $2
                UNION ALL SELECT room_id FROM chat_group_members WHERE user_id = $2
             )
             SELECT r.id, r.kind, r.title, r.owner_id, r.created_at, r.ai_folder_id, r.external_id, r.external_id_alias FROM chat_room_details r
             JOIN (SELECT id FROM visible WHERE ($1::bigint IS NULL OR id < $1) ORDER BY id DESC LIMIT $3) page USING (id)
             ORDER BY r.id DESC",
        )
        .bind(before)
        .bind(actor)
        .bind((limit + 1) as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        finish(tx, room_page(rooms, limit)).await
    }

    async fn open_direct(&self, req: Request<DirectRequest>) -> Reply<Room> {
        let (mut tx, actor) = self.session(req.metadata(), false).await?;
        let other = positive(req.into_inner().user_id)?;
        if other == actor {
            return Err(Status::invalid_argument(
                "개인 채팅에는 다른 사용자가 필요합니다.",
            ));
        }
        require_active(&mut tx, &[other]).await?;
        let (low, high) = (actor.min(other), actor.max(other));
        sqlx::query("INSERT INTO chat_rooms (kind, title, direct_low_id, direct_high_id)
                     VALUES ('DIRECT', '', $1, $2) ON CONFLICT (direct_low_id, direct_high_id) WHERE kind = 'DIRECT' DO NOTHING")
            .bind(low)
            .bind(high)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        // 충돌한 삽입이 다른 트랜잭션에서 막 커밋됐더라도 별도 문장의 스냅샷에서 방을 찾는다.
        let value = sqlx::query_as(
            "SELECT id, kind, title, owner_id, created_at, ai_folder_id, external_id, NULL::text FROM chat_rooms
             WHERE kind = 'DIRECT' AND direct_low_id = $1 AND direct_high_id = $2",
        )
        .bind(low)
        .bind(high)
        .fetch_one(&mut *tx)
        .await
        .map(room)
        .map_err(db_error)?;
        finish(tx, value).await
    }

    async fn get_global(&self, req: Request<()>) -> Reply<Room> {
        let (mut tx, _) = self.session(req.metadata(), false).await?;
        let value = sqlx::query_as(
            "SELECT id, kind, title, owner_id, created_at, ai_folder_id, external_id, external_id_alias FROM chat_room_details WHERE kind = 'GLOBAL'",
        )
        .fetch_one(&mut *tx)
        .await
        .map(room)
        .map_err(db_error)?;
        finish(tx, value).await
    }

    async fn create_group(&self, req: Request<GroupRequest>) -> Reply<Room> {
        let (mut tx, actor) = self.session(req.metadata(), false).await?;
        let q = req.into_inner();
        let title = valid_title(&q.title)?;
        let mut members = q.member_ids;
        if members.len() > MAX_GROUP_SIZE {
            return Err(group_full());
        }
        for &id in &members {
            positive(id)?;
        }
        members.retain(|&id| id != actor);
        members.sort_unstable();
        members.dedup();
        if members.len() >= MAX_GROUP_SIZE {
            return Err(group_full());
        }
        require_active(&mut tx, &members).await?;
        let created = create_group_room(&mut tx, actor, title).await?;
        sqlx::query("INSERT INTO chat_group_members (room_id, user_id, slot)
                     SELECT $1, user_id, (member_number + 1)::smallint FROM unnest($2::bigint[]) WITH ORDINALITY AS member(user_id, member_number)")
            .bind(created.id)
            .bind(members)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        finish(tx, created).await
    }

    async fn create_ai(&self, req: Request<AiRoomRequest>) -> Reply<Room> {
        folders::create_session(self, req).await
    }

    async fn create_ai_folder(&self, req: Request<CreateAiFolderRequest>) -> Reply<AiFolder> {
        folders::create_folder(self, req).await
    }

    async fn list_ai_folders(&self, req: Request<RoomPageRequest>) -> Reply<AiFolderPage> {
        folders::list_folders(self, req).await
    }

    async fn list_ai_folder_sessions(&self, req: Request<AiFolderPageRequest>) -> Reply<RoomPage> {
        folders::list_sessions(self, req).await
    }

    async fn list_service_ai_sessions(
        &self,
        req: Request<RoomPageRequest>,
    ) -> Reply<ServiceAiSessionPage> {
        service_ai::list(self, req).await
    }

    async fn open_service_ai_session(
        &self,
        req: Request<ServiceAiSessionRequest>,
    ) -> Reply<ServiceAiSession> {
        service_ai::open(self, req).await
    }

    async fn list_service_ai_messages(
        &self,
        req: Request<MessagePageRequest>,
    ) -> Reply<MessagePage> {
        service_ai::messages(self, req).await
    }

    async fn begin_service_ai_turn(&self, req: Request<SendMessageRequest>) -> Reply<AiTurn> {
        service_ai::begin(self, req).await
    }

    async fn finish_service_ai_turn(
        &self,
        req: Request<FinishAiTurnRequest>,
    ) -> Reply<AiTurnResult> {
        service_ai::complete(self, req).await
    }

    async fn cancel_service_ai_turn(&self, req: Request<AiTurnTarget>) -> Reply<()> {
        service_ai::cancel(self, req).await
    }

    async fn authorize_ai_completion(&self, req: Request<()>) -> Reply<()> {
        service_ai::authorize_completion(self, req).await
    }

    async fn list_members(&self, req: Request<MemberPageRequest>) -> Reply<MemberPage> {
        let (mut tx, actor) = self.session(req.metadata(), false).await?;
        let q = req.into_inner();
        let after = q.after_user_id.map(positive).transpose()?.unwrap_or(0);
        let limit = page_size(q.limit)?;
        let (kind, _) = accessible_room(&mut tx, q.room_id, actor, false).await?;
        if kind == "GLOBAL" {
            return Err(Status::failed_precondition(
                "전체 채팅방은 사용자 목록을 제공하지 않습니다.",
            ));
        }
        let mut members: Vec<_> = sqlx::query_as::<_, (i64, bool)>(
            "SELECT user_id, is_owner FROM (
                SELECT owner_id AS user_id, true AS is_owner FROM chat_rooms WHERE id = $1 AND owner_id IS NOT NULL
                UNION ALL SELECT direct_low_id, false FROM chat_rooms WHERE id = $1 AND kind = 'DIRECT'
                UNION ALL SELECT direct_high_id, false FROM chat_rooms WHERE id = $1 AND kind = 'DIRECT'
                UNION ALL SELECT user_id, false FROM chat_group_members WHERE room_id = $1
             ) members WHERE user_id > $2 ORDER BY user_id LIMIT $3",
        )
        .bind(q.room_id)
        .bind(after)
        .bind((limit + 1) as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(|(user_id, owner)| Member { user_id, owner })
        .collect();
        let more = members.len() > limit;
        members.truncate(limit);
        let next_after_user_id = members.last().filter(|_| more).map(|member| member.user_id);
        finish(
            tx,
            MemberPage {
                members,
                next_after_user_id,
            },
        )
        .await
    }

    async fn add_member(&self, req: Request<MemberRequest>) -> Reply<()> {
        let (mut tx, actor) = self.session(req.metadata(), false).await?;
        let q = req.into_inner();
        positive(q.user_id)?;
        own_group(&mut tx, q.room_id, actor).await?;
        let already_added: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM chat_group_members WHERE room_id = $1 AND user_id = $2)",
        )
        .bind(q.room_id)
        .bind(q.user_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
        if actor != q.user_id && !already_added {
            require_active(&mut tx, &[q.user_id]).await?;
            let inserted = sqlx::query(
                "INSERT INTO chat_group_members (room_id, user_id, slot)
                 SELECT $1, $2, candidate FROM generate_series(2, 100) slots(candidate)
                 WHERE NOT EXISTS (SELECT FROM chat_group_members WHERE room_id = $1 AND slot = candidate)
                 ORDER BY candidate LIMIT 1",
            )
            .bind(q.room_id)
            .bind(q.user_id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            if inserted.rows_affected() == 0 {
                return Err(group_full());
            }
        }
        finish(tx, ()).await
    }

    async fn remove_member(&self, req: Request<MemberRequest>) -> Reply<()> {
        let (mut tx, actor) = self.session(req.metadata(), false).await?;
        let q = req.into_inner();
        positive(q.user_id)?;
        own_group(&mut tx, q.room_id, actor).await?;
        if actor == q.user_id {
            return Err(Status::failed_precondition(
                "그룹 소유자는 멤버에서 제거할 수 없습니다.",
            ));
        }
        sqlx::query("DELETE FROM chat_group_members WHERE room_id = $1 AND user_id = $2")
            .bind(q.room_id)
            .bind(q.user_id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        finish(tx, ()).await
    }

    async fn list_messages(&self, req: Request<MessagePageRequest>) -> Reply<MessagePage> {
        let (tx, actor) = self.session(req.metadata(), false).await?;
        message_page(tx, actor, req.into_inner()).await
    }

    async fn send_message(&self, req: Request<SendMessageRequest>) -> Reply<Message> {
        let (mut tx, actor) = self.session(req.metadata(), false).await?;
        let q = req.into_inner();
        validate_content(&q.content)?;
        let (kind, _) = accessible_room(&mut tx, q.room_id, actor, true).await?;
        if kind == "AI" {
            return Err(Status::failed_precondition(
                "AI 채팅방에서는 AI 대화 요청을 사용하세요.",
            ));
        }
        let value = insert_message(&mut tx, q.room_id, &kind, Some(actor), &q.content).await?;
        finish(tx, value).await
    }

    async fn begin_ai_turn(&self, req: Request<SendMessageRequest>) -> Reply<AiTurn> {
        ai::begin(self, req).await
    }

    async fn finish_ai_turn(&self, req: Request<FinishAiTurnRequest>) -> Reply<AiTurnResult> {
        ai::complete(self, req).await
    }

    async fn cancel_ai_turn(&self, req: Request<AiTurnTarget>) -> Reply<()> {
        ai::cancel(self, req).await
    }
}

fn group_full() -> Status {
    Status::resource_exhausted("그룹 채팅방 인원은 소유자를 포함해 최대 100명입니다.")
}
