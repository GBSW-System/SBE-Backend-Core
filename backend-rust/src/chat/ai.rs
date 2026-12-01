//! AI 제공자를 호출하는 동안 트랜잭션을 열어 두지 않고, 응답이 오면 질문과 답변을 함께 확정한다.

use super::*;
use time::Date;
use uuid::Uuid;

const HISTORY_SIZE: i64 = 12;
const USER_DAILY_LIMIT: i16 = 20;
const GLOBAL_DAILY_LIMIT: i16 = 500;
const LEASE_SECONDS: i32 = 60;

async fn own_ai(
    db: &mut PgConnection,
    room_id: i64,
    actor: i64,
    service_id: i64,
) -> Result<(), Status> {
    let (kind, owner) = accessible_room(db, room_id, actor, true).await?;
    if kind != "AI" || owner != Some(actor) {
        return Err(missing());
    }
    let owner_service: Option<i64> = sqlx::query_scalar(
        "SELECT f.service_id FROM chat_rooms r JOIN chat_ai_folders f ON f.id = r.ai_folder_id
         WHERE r.id = $1 FOR KEY SHARE OF f",
    )
    .bind(room_id)
    .fetch_one(db)
    .await
    .map_err(db_error)?;
    if owner_service.is_some_and(|owner_service| owner_service != service_id) {
        return Err(missing());
    }
    Ok(())
}

fn turn_token(value: &str) -> Result<Uuid, Status> {
    Uuid::parse_str(value)
        .map_err(|_| Status::invalid_argument("AI 요청 식별자가 유효하지 않습니다."))
}

pub(super) async fn charge_attempt(db: &mut PgConnection, actor: i64) -> Result<(), Status> {
    let today: Date = sqlx::query_scalar("SELECT (clock_timestamp() AT TIME ZONE 'UTC')::date")
        .fetch_one(&mut *db)
        .await
        .map_err(db_error)?;
    let personal = sqlx::query(
        "INSERT INTO chat_ai_usage AS usage (user_id, usage_day, attempts) VALUES ($1, $2, 1)
         ON CONFLICT (user_id) DO UPDATE
         SET usage_day = EXCLUDED.usage_day,
             attempts = CASE WHEN usage.usage_day < EXCLUDED.usage_day THEN 1 ELSE usage.attempts + 1 END
         WHERE usage.usage_day < EXCLUDED.usage_day OR (usage.usage_day = EXCLUDED.usage_day AND usage.attempts < $3)",
    )
    .bind(actor)
    .bind(today)
    .bind(USER_DAILY_LIMIT)
    .execute(&mut *db)
    .await
    .map_err(db_error)?;
    if personal.rows_affected() == 0 {
        return Err(Status::resource_exhausted(
            "사용자의 하루 AI 채팅 요청 한도에 도달했습니다.",
        ));
    }
    let global = sqlx::query(
        "INSERT INTO chat_ai_budget AS budget (usage_day, attempts) VALUES ($1, 1)
         ON CONFLICT (singleton) DO UPDATE
         SET usage_day = EXCLUDED.usage_day,
             attempts = CASE WHEN budget.usage_day < EXCLUDED.usage_day THEN 1 ELSE budget.attempts + 1 END
         WHERE budget.usage_day < EXCLUDED.usage_day OR (budget.usage_day = EXCLUDED.usage_day AND budget.attempts < $2)",
    )
    .bind(today)
    .bind(GLOBAL_DAILY_LIMIT)
    .execute(&mut *db)
    .await
    .map_err(db_error)?;
    if global.rows_affected() == 0 {
        return Err(Status::resource_exhausted(
            "서버의 하루 AI 채팅 요청 한도에 도달했습니다.",
        ));
    }
    Ok(())
}

/// 신뢰된 게이트웨이에 이전 대화와 새 질문을 돌려주고, 방에 60초짜리 진행 상태를 남긴다.
pub(super) async fn begin(
    handler: &ChatHandler,
    req: Request<SendMessageRequest>,
) -> Reply<AiTurn> {
    let (tx, actor, service) = handler.sender(req.metadata(), true).await?;
    begin_turn(tx, actor, service, req.into_inner()).await
}

pub(super) async fn begin_turn(
    mut tx: Tx,
    actor: i64,
    service: ServiceCredential,
    q: SendMessageRequest,
) -> Reply<AiTurn> {
    validate_content(&q.content)?;
    let prompt = q.content.trim().to_owned();
    own_ai(&mut tx, q.room_id, actor, service.service_id).await?;
    let token = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO chat_ai_pending AS pending
             (room_id, token, prompt, expires_at, service_account_id, credential_revision, lifecycle_revision)
         VALUES ($1, $2, $3, clock_timestamp() + make_interval(secs => $4), $5, $6, $7)
         ON CONFLICT (room_id) DO UPDATE
         SET token = EXCLUDED.token, prompt = EXCLUDED.prompt, expires_at = EXCLUDED.expires_at,
             service_account_id = EXCLUDED.service_account_id, credential_revision = EXCLUDED.credential_revision,
             lifecycle_revision = EXCLUDED.lifecycle_revision
         WHERE pending.expires_at <= clock_timestamp()",
    )
    .bind(q.room_id)
    .bind(token)
    .bind(&prompt)
    .bind(f64::from(LEASE_SECONDS))
    .bind(service.account_id)
    .bind(service.credential_revision)
    .bind(service.lifecycle_revision)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    if inserted.rows_affected() == 0 {
        return Err(Status::aborted("이 채팅방에서 AI 답변을 처리 중입니다."));
    }
    charge_attempt(&mut tx, actor).await?;
    let mut history: Vec<_> = sqlx::query_as(
        "SELECT id, room_id, sender_user_id, author, content, created_at FROM chat_messages
         WHERE room_id = $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(q.room_id)
    .bind(HISTORY_SIZE)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?
    .into_iter()
    .map(message)
    .collect();
    history.reverse();
    finish(
        tx,
        AiTurn {
            token: token.to_string(),
            history,
            prompt,
        },
    )
    .await
}

/// 같은 소유자와 서비스 자격으로만 예약을 확정하고 질문·답변을 한 번 기록한다.
pub(super) async fn complete(
    handler: &ChatHandler,
    req: Request<FinishAiTurnRequest>,
) -> Reply<AiTurnResult> {
    let (tx, actor, service) = handler.sender(req.metadata(), true).await?;
    complete_turn(tx, actor, service, req.into_inner()).await
}

pub(super) async fn complete_turn(
    mut tx: Tx,
    actor: i64,
    service: ServiceCredential,
    q: FinishAiTurnRequest,
) -> Reply<AiTurnResult> {
    let token = turn_token(&q.token)?;
    validate_content(&q.reply)?;
    own_ai(&mut tx, q.room_id, actor, service.service_id).await?;
    let prompt: String = sqlx::query_scalar(
        "DELETE FROM chat_ai_pending WHERE room_id = $1 AND token = $2
         AND service_account_id = $3 AND credential_revision = $4 AND lifecycle_revision = $5
         AND expires_at > clock_timestamp() RETURNING prompt",
    )
    .bind(q.room_id)
    .bind(token)
    .bind(service.account_id)
    .bind(service.credential_revision)
    .bind(service.lifecycle_revision)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| Status::aborted("이 자격으로 확정할 수 있는 AI 요청이 없습니다."))?;
    let user_message = insert_message(&mut tx, q.room_id, "AI", Some(actor), &prompt).await?;
    let assistant_message = insert_message(&mut tx, q.room_id, "AI", None, &q.reply).await?;
    finish(
        tx,
        AiTurnResult {
            user_message: Some(user_message),
            assistant_message: Some(assistant_message),
        },
    )
    .await
}

/// 제공자 오류 또는 요청 취소가 발생하면 진행 상태의 질문을 지운다. 이미 청구된 시도는 유지한다.
pub(super) async fn cancel(handler: &ChatHandler, req: Request<AiTurnTarget>) -> Reply<()> {
    let (tx, actor, service) = handler.sender(req.metadata(), false).await?;
    cancel_turn(tx, actor, service, req.into_inner()).await
}

pub(super) async fn cancel_turn(
    mut tx: Tx,
    actor: i64,
    service: ServiceCredential,
    q: AiTurnTarget,
) -> Reply<()> {
    let token = turn_token(&q.token)?;
    own_ai(&mut tx, q.room_id, actor, service.service_id).await?;
    sqlx::query(
        "DELETE FROM chat_ai_pending WHERE room_id = $1 AND token = $2
         AND service_account_id = $3 AND credential_revision = $4 AND lifecycle_revision = $5",
    )
    .bind(q.room_id)
    .bind(token)
    .bind(service.account_id)
    .bind(service.credential_revision)
    .bind(service.lifecycle_revision)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    finish(tx, ()).await
}
