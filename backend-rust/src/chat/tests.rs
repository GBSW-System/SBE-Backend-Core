//! 채팅방 참가 권한, 동시 초대 정원, 메시지 커서와 AI 응답 확정 규칙을 검증한다.

use super::*;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tonic::Code;

fn request<T>(user: i64, value: T) -> Request<T> {
    let mut req = Request::new(value);
    req.metadata_mut().insert(
        "authorization",
        format!("Bearer chat-test-{user}").parse().unwrap(),
    );
    req
}

fn service_request<T>(user: i64, token: &'static str, value: T) -> Request<T> {
    let mut req = request(user, value);
    req.metadata_mut()
        .insert(SERVICE_TOKEN_HEADER, MetadataValue::from_static(token));
    req
}

fn sender<T>(user: i64, value: T) -> Request<T> {
    service_request(user, "chat-service-a", value)
}

async fn setup(pool: &PgPool) -> anyhow::Result<ChatHandler> {
    sqlx::query("INSERT INTO users (id, name, account_type, status)
                 SELECT id, '채팅 테스트 ' || id, 'OTHER', 'ACTIVE' FROM generate_series(1, 102) users(id)")
        .execute(pool)
        .await?;
    for user in 1..=3 {
        sqlx::query("INSERT INTO user_sessions (user_id, token_hash, expires_at) VALUES ($1, $2, now() + interval '1 hour')")
            .bind(user as i64)
            .bind(&Sha256::digest(format!("chat-test-{user}").as_bytes())[..])
            .execute(pool)
            .await?;
    }
    sqlx::query(
        "INSERT INTO user_permissions (user_id, permission_id)
                 SELECT 1, id FROM permissions WHERE code = 'core.chat.ai.use'",
    )
    .execute(pool)
    .await?;
    sqlx::raw_sql(
        "INSERT INTO services (id, code, name, status) VALUES
             (40, 'chat-a', 'Chat test A', 'ACTIVE'), (41, 'chat-b', 'Chat test B', 'ACTIVE');
         INSERT INTO service_accounts (id, service_id, client_id, name, status, token_hash) VALUES
             (40, 40, 'chat-service-a', 'Chat test A', 'ACTIVE', sha256('chat-service-a'::bytea)),
             (41, 41, 'chat-service-b', 'Chat test B', 'ACTIVE', sha256('chat-service-b'::bytea)),
             (42, 41, 'chat-service-no-scope', 'No send scope', 'ACTIVE', sha256('chat-service-no-scope'::bytea));
         INSERT INTO service_account_permissions (service_account_id, permission_id)
             SELECT a.id, p.id FROM service_accounts a CROSS JOIN permissions p
             WHERE a.id IN (40, 41) AND p.code = 'service-account.chat.send';",
    )
    .execute(pool)
    .await?;
    Ok(ChatHandler::new(Database::from_pool(pool.clone())))
}

fn sent(room_id: i64, content: &str) -> SendMessageRequest {
    SendMessageRequest {
        room_id,
        content: content.into(),
    }
}

fn expect_service_error(status: Status, code: Code, marker: &str) {
    assert_eq!(status.code(), code);
    assert_eq!(
        status
            .metadata()
            .get(CHAT_ERROR_HEADER)
            .unwrap()
            .to_str()
            .unwrap(),
        marker
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn ai_folder_sessions_have_independent_histories_and_require_ownership(
    pool: PgPool,
) -> anyhow::Result<()> {
    let chat = setup(&pool).await?;
    sqlx::query(
        "INSERT INTO user_permissions (user_id, permission_id)
         SELECT 2, id FROM permissions WHERE code = 'core.chat.ai.use'",
    )
    .execute(&pool)
    .await?;
    let folder = chat
        .create_ai_folder(request(
            1,
            CreateAiFolderRequest {
                title: "수학".into(),
            },
        ))
        .await?
        .into_inner();
    let session = |title: &str| AiRoomRequest {
        title: title.into(),
        folder_id: Some(folder.id),
    };
    assert_eq!(
        chat.create_ai(request(2, session("다른 사람의 폴더")))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound,
    );
    let first = chat
        .create_ai(request(1, session("미분")))
        .await?
        .into_inner();
    let second = chat
        .create_ai(request(1, session("적분")))
        .await?
        .into_inner();
    assert_ne!(first.id, second.id);
    assert_eq!(first.ai_folder_id, Some(folder.id));
    assert_eq!(second.ai_folder_id, Some(folder.id));

    let page = AiFolderPageRequest {
        folder_id: folder.id,
        before_id: None,
        limit: Some(1),
    };
    assert_eq!(
        chat.list_ai_folder_sessions(request(2, page.clone()))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound,
    );
    let latest = chat
        .list_ai_folder_sessions(request(1, page.clone()))
        .await?
        .into_inner();
    assert_eq!(latest.rooms, vec![second.clone()]);
    assert_eq!(latest.next_before_id, Some(second.id));
    let older = chat
        .list_ai_folder_sessions(request(
            1,
            AiFolderPageRequest {
                before_id: latest.next_before_id,
                ..page
            },
        ))
        .await?
        .into_inner();
    assert_eq!(older.rooms, vec![first.clone()]);
    assert_eq!(older.next_before_id, None);
    let first_folders = chat
        .list_ai_folders(request(1, RoomPageRequest::default()))
        .await?
        .into_inner()
        .folders;
    let second_folders = chat
        .list_ai_folders(request(2, RoomPageRequest::default()))
        .await?
        .into_inner()
        .folders;
    assert_eq!(first_folders, [folder]);
    assert!(second_folders.is_empty());

    let turn = chat
        .begin_ai_turn(sender(1, sent(first.id, "미분이 뭐야?")))
        .await?
        .into_inner();
    let reply = chat
        .finish_ai_turn(sender(
            1,
            FinishAiTurnRequest {
                room_id: first.id,
                token: turn.token,
                reply: "변화율이에요.".into(),
            },
        ))
        .await?
        .into_inner();
    let second_turn = chat
        .begin_ai_turn(sender(1, sent(second.id, "적분이 뭐야?")))
        .await?
        .into_inner();
    assert!(second_turn.history.is_empty());
    let first_turn = chat
        .begin_ai_turn(sender(1, sent(first.id, "예시를 들어줘.")))
        .await?
        .into_inner();
    assert_eq!(
        first_turn.history,
        vec![
            reply.user_message.unwrap(),
            reply.assistant_message.unwrap()
        ]
    );
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn legacy_ai_sessions_share_one_default_folder_even_when_created_together(
    pool: PgPool,
) -> anyhow::Result<()> {
    let chat = setup(&pool).await?;
    let (first, second) = tokio::join!(
        chat.create_ai(request(1, AiRoomRequest::default())),
        chat.create_ai(request(1, AiRoomRequest::default())),
    );
    let (first, second) = (first?.into_inner(), second?.into_inner());
    let folders = chat
        .list_ai_folders(request(1, RoomPageRequest::default()))
        .await?
        .into_inner()
        .folders;
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].title, "기본 폴더");
    assert_eq!(first.ai_folder_id, Some(folders[0].id));
    assert_eq!(second.ai_folder_id, Some(folders[0].id));
    assert_ne!(first.id, second.id);
    Ok(())
}

fn delegated_request<T>(token: &str, account: &'static str, value: T) -> Request<T> {
    let mut request = Request::new(value);
    request
        .metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    request
        .metadata_mut()
        .insert(SERVICE_TOKEN_HEADER, MetadataValue::from_static(account));
    request.metadata_mut().insert(
        service_ai::DELEGATION_SCOPE_HEADER,
        MetadataValue::from_static("sample.self"),
    );
    request
}

#[sqlx::test(migrations = "./migrations")]
async fn delegated_sessions_scope_room_ids_to_each_service_and_user(
    pool: PgPool,
) -> anyhow::Result<()> {
    use crate::rpc::bridge::{DelegationRequest, school_bridge_server::SchoolBridge as _};
    use crate::school_bridge::SchoolBridge;

    let chat = setup(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO services (id, code, name, status) VALUES
             (50, 'editor', 'Editor', 'ACTIVE'), (51, 'journal', 'Journal', 'ACTIVE');
         INSERT INTO chat_ai_collection_views VALUES ('editor', -1, 'Editor collection', 'documentId');
         INSERT INTO permissions(code, name, is_system, delegation_enabled)
             VALUES ('service-account.sample.self', 'Sample delegation', true, true);
         INSERT INTO service_accounts (id, service_id, client_id, name, status, token_hash) VALUES
             (50, 50, 'editor-sender', 'Editor sender', 'ACTIVE', sha256('editor-sender'::bytea)),
             (51, 51, 'journal', 'Journal', 'ACTIVE', sha256('journal'::bytea)),
             (52, 50, 'editor-reader', 'Editor reader', 'ACTIVE', sha256('editor-reader'::bytea));
         INSERT INTO service_account_permissions (service_account_id, permission_id)
             SELECT a.id, p.id FROM service_accounts a CROSS JOIN permissions p
             WHERE a.id IN (50, 51, 52) AND p.code = 'service-account.sample.self'
                OR a.id IN (50, 51) AND p.code = 'service-account.chat.send';",
    )
    .execute(&pool)
    .await?;
    let bridge = SchoolBridge::new(Database::from_pool(pool.clone()));
    let issue = |user, service_id| {
        bridge.delegate(request(
            user,
            DelegationRequest {
                service_id,
                scope: "sample.self".into(),
                class_id: None,
            },
        ))
    };
    let owner = issue(1, 50).await?.into_inner().token;
    let peer = issue(2, 50).await?.into_inner().token;
    let other_service = issue(1, 51).await?.into_inner().token;
    let page = |room_id| MessagePageRequest {
        room_id,
        ..Default::default()
    };
    let input = |external_id| ServiceAiSessionRequest {
        external_id,
        collection_title: "Collection".into(),
        title: format!("Entry {external_id}"),
    };
    let folder_request = |before_id| AiFolderPageRequest {
        folder_id: -1,
        before_id,
        limit: Some(1),
    };

    assert_eq!(
        chat.list_service_ai_messages(delegated_request(&owner, "editor-reader", page(123)))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound,
    );
    assert!(
        chat.list_service_ai_sessions(delegated_request(
            &other_service,
            "journal",
            RoomPageRequest::default()
        ))
        .await?
        .into_inner()
        .sessions
        .is_empty()
    );
    assert_eq!(
        chat.open_service_ai_session(delegated_request(&owner, "journal", input(123)))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated,
    );
    assert_eq!(
        chat.create_ai(request(
            1,
            AiRoomRequest {
                folder_id: Some(-1),
                title: "직접 추가".into()
            }
        ))
        .await
        .unwrap_err()
        .code(),
        Code::InvalidArgument,
    );
    chat.authorize_ai_completion(delegated_request(&owner, "editor-sender", ()))
        .await?;
    assert_eq!(
        chat.authorize_ai_completion(delegated_request(&peer, "editor-sender", ()))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied,
    );
    let feedback_rows: (i16, i64, i64, i64) = sqlx::query_as(
        "SELECT attempts, (SELECT count(*) FROM chat_rooms WHERE kind = 'AI'),
                (SELECT count(*) FROM chat_ai_pending), (SELECT count(*) FROM chat_messages)
         FROM chat_ai_usage WHERE user_id = 1",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(feedback_rows, (1, 0, 0, 0));

    let open = |token, problem_id| {
        chat.open_service_ai_session(delegated_request(token, "editor-reader", input(problem_id)))
    };
    let (first, simultaneous) = tokio::join!(open(&owner, 123), open(&owner, 123));
    let first = first?.into_inner();
    assert_eq!(first, simultaneous?.into_inner());
    assert_eq!((first.ai_folder_id, first.external_id), (-1, 123));
    let second = open(&owner, 7).await?.into_inner();
    let peer_room = open(&peer, 123).await?.into_inner();
    assert_ne!(first.room_id, peer_room.room_id);
    let journal_room = chat
        .open_service_ai_session(delegated_request(&other_service, "journal", input(123)))
        .await?
        .into_inner();
    assert_ne!(first.room_id, journal_room.room_id);
    assert_eq!(
        chat.begin_ai_turn(service_request(1, "journal", sent(first.room_id, "질문")))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound,
    );
    let first_page = chat
        .list_service_ai_sessions(delegated_request(
            &owner,
            "editor-reader",
            RoomPageRequest {
                limit: Some(1),
                before_id: None,
            },
        ))
        .await?
        .into_inner();
    assert_eq!(first_page.sessions, vec![first.clone()]);
    assert_eq!(first_page.next_before_id, Some(123));
    let public_folder = chat
        .list_ai_folder_sessions(request(1, folder_request(first_page.next_before_id)))
        .await?
        .into_inner();
    assert_eq!(public_folder.rooms[0].external_id, Some(7));
    assert_eq!(public_folder.rooms[0].ai_folder_id, Some(-1));
    assert_eq!(public_folder.rooms[0].id, second.room_id);
    assert_eq!(
        public_folder.rooms[0].external_id_alias.as_deref(),
        Some("documentId")
    );

    assert_eq!(
        chat.begin_service_ai_turn(delegated_request(&peer, "editor-sender", sent(123, "질문")))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied,
    );
    assert_eq!(
        chat.begin_service_ai_turn(delegated_request(
            &owner,
            "editor-reader",
            sent(123, "질문")
        ))
        .await
        .unwrap_err()
        .code(),
        Code::PermissionDenied,
    );
    let turn = chat
        .begin_service_ai_turn(delegated_request(
            &owner,
            "editor-sender",
            sent(123, "질문"),
        ))
        .await?
        .into_inner();
    chat.finish_service_ai_turn(delegated_request(
        &owner,
        "editor-sender",
        FinishAiTurnRequest {
            room_id: 123,
            token: turn.token,
            reply: "답변".into(),
        },
    ))
    .await?;
    let messages = chat
        .list_service_ai_messages(delegated_request(&owner, "editor-reader", page(123)))
        .await?
        .into_inner()
        .messages;
    assert_eq!(
        messages
            .iter()
            .map(|value| (value.room_id, value.content.as_str()))
            .collect::<Vec<_>>(),
        vec![(first.room_id, "질문"), (first.room_id, "답변")]
    );
    assert!(
        chat.list_service_ai_messages(delegated_request(&peer, "editor-reader", page(123)))
            .await?
            .into_inner()
            .messages
            .is_empty()
    );
    assert!(
        chat.list_service_ai_messages(delegated_request(&owner, "editor-reader", page(7)))
            .await?
            .into_inner()
            .messages
            .is_empty()
    );
    assert_eq!(
        chat.list_messages(request(2, page(first.room_id)))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    sqlx::query("UPDATE chat_ai_usage SET attempts = 20 WHERE user_id = 1")
        .execute(&pool)
        .await?;
    assert_eq!(
        chat.authorize_ai_completion(delegated_request(&owner, "editor-sender", ()))
            .await
            .unwrap_err()
            .code(),
        Code::ResourceExhausted,
    );
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn only_ai_turns_require_an_active_scoped_service(pool: PgPool) -> anyhow::Result<()> {
    let chat = setup(&pool).await?;
    let global_id = chat.get_global(request(1, ())).await?.into_inner().id;
    let human_message = sent(global_id, "사용자 확인");
    let saved = chat
        .send_message(request(1, human_message.clone()))
        .await?
        .into_inner();
    assert_eq!(saved.sender_user_id, Some(1));
    assert_eq!(
        chat.send_message(sender(999, human_message))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    let room_id = chat
        .create_ai(request(1, AiRoomRequest::default()))
        .await?
        .into_inner()
        .id;
    let message = sent(room_id, "서비스 확인");
    assert_eq!(
        chat.send_message(request(1, message.clone()))
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
    expect_service_error(
        chat.begin_ai_turn(request(1, message.clone()))
            .await
            .unwrap_err(),
        Code::Unauthenticated,
        "SERVICE_TOKEN_INVALID",
    );
    for raw in [
        "unknown-service",
        "chat-test-1",
        "Bearer chat-service-a",
        "chat-service-a,chat-service-a",
    ] {
        expect_service_error(
            chat.begin_ai_turn(service_request(1, raw, message.clone()))
                .await
                .unwrap_err(),
            Code::Unauthenticated,
            "SERVICE_TOKEN_INVALID",
        );
    }
    let mut duplicated = sender(1, message.clone());
    duplicated.metadata_mut().append(
        SERVICE_TOKEN_HEADER,
        MetadataValue::from_static("chat-service-b"),
    );
    expect_service_error(
        chat.begin_ai_turn(duplicated).await.unwrap_err(),
        Code::Unauthenticated,
        "SERVICE_TOKEN_INVALID",
    );
    expect_service_error(
        chat.begin_ai_turn(service_request(1, "chat-service-no-scope", message.clone()))
            .await
            .unwrap_err(),
        Code::PermissionDenied,
        "SERVICE_SCOPE_REQUIRED",
    );
    let missing_session = chat
        .begin_ai_turn(sender(999, message.clone()))
        .await
        .unwrap_err();
    assert_eq!(missing_session.code(), Code::Unauthenticated);
    assert!(missing_session.metadata().get(CHAT_ERROR_HEADER).is_none());
    sqlx::query("UPDATE services SET status = 'INACTIVE' WHERE id = 41")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE service_accounts SET status = 'REVOKED' WHERE id = 40")
        .execute(&pool)
        .await?;
    for raw in ["chat-service-a", "chat-service-b"] {
        expect_service_error(
            chat.begin_ai_turn(service_request(1, raw, message.clone()))
                .await
                .unwrap_err(),
            Code::Unauthenticated,
            "SERVICE_TOKEN_INVALID",
        );
    }
    let page = chat
        .list_messages(request(
            1,
            MessagePageRequest {
                room_id,
                ..Default::default()
            },
        ))
        .await?
        .into_inner();
    assert!(page.messages.is_empty());
    let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM chat_ai_pending")
        .fetch_one(&pool)
        .await?;
    assert_eq!(pending, 0);
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn private_direct_rooms_and_forward_message_cursor(pool: PgPool) -> anyhow::Result<()> {
    let chat = setup(&pool).await?;
    let (a, b) = tokio::join!(
        chat.open_direct(request(1, DirectRequest { user_id: 2 })),
        chat.open_direct(request(2, DirectRequest { user_id: 1 })),
    );
    let room_id = a?.into_inner().id;
    assert_eq!(b?.into_inner().id, room_id);
    assert_eq!(
        chat.get_global(Request::new(())).await.unwrap_err().code(),
        Code::Unauthenticated
    );
    let global = chat.get_global(request(3, ())).await?.into_inner();
    let rooms = chat
        .list_rooms(request(3, RoomPageRequest::default()))
        .await?
        .into_inner()
        .rooms;
    assert_eq!(rooms, vec![global]);
    assert_eq!(
        chat.send_message(sender(3, sent(room_id, "외부 메시지")))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    assert_eq!(
        chat.list_messages(request(
            3,
            MessagePageRequest {
                room_id,
                ..Default::default()
            }
        ))
        .await
        .unwrap_err()
        .code(),
        Code::NotFound,
    );
    let one = chat
        .send_message(sender(1, sent(room_id, "첫 번째")))
        .await?
        .into_inner();
    let two = chat
        .send_message(sender(2, sent(room_id, "두 번째")))
        .await?
        .into_inner();
    assert_eq!(two.sender_user_id, Some(2));
    let latest = chat
        .list_messages(request(
            1,
            MessagePageRequest {
                room_id,
                limit: Some(1),
                ..Default::default()
            },
        ))
        .await?
        .into_inner();
    assert_eq!(latest.messages, vec![two.clone()]);
    assert_eq!(latest.next_before_id, Some(two.id));
    let older = chat
        .list_messages(request(
            1,
            MessagePageRequest {
                room_id,
                before_id: latest.next_before_id,
                ..Default::default()
            },
        ))
        .await?
        .into_inner();
    assert_eq!(older.messages, vec![one]);
    let empty = chat
        .list_messages(request(
            1,
            MessagePageRequest {
                room_id,
                after_id: latest.next_after_id,
                ..Default::default()
            },
        ))
        .await?
        .into_inner();
    assert!(empty.messages.is_empty());
    let three = chat
        .send_message(sender(1, sent(room_id, "세 번째")))
        .await?
        .into_inner();
    let next = chat
        .list_messages(request(
            2,
            MessagePageRequest {
                room_id,
                after_id: empty.next_after_id,
                ..Default::default()
            },
        ))
        .await?
        .into_inner();
    assert_eq!(next.next_after_id, Some(three.id));
    assert_eq!(next.messages, vec![three]);
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn ai_turn_cannot_switch_service_accounts_or_credentials(pool: PgPool) -> anyhow::Result<()> {
    let chat = setup(&pool).await?;
    let room_id = chat
        .create_ai(request(1, AiRoomRequest::default()))
        .await?
        .into_inner()
        .id;
    let message = sent(room_id, "저장할 질문");
    expect_service_error(
        chat.begin_ai_turn(request(1, message.clone()))
            .await
            .unwrap_err(),
        Code::Unauthenticated,
        "SERVICE_TOKEN_INVALID",
    );
    let turn = chat.begin_ai_turn(sender(1, message)).await?.into_inner();
    let cancel = AiTurnTarget {
        room_id,
        token: turn.token.clone(),
    };
    chat.cancel_ai_turn(service_request(1, "chat-service-b", cancel.clone()))
        .await?;
    let answer = FinishAiTurnRequest {
        room_id,
        token: turn.token,
        reply: "저장할 답변".into(),
    };
    assert_eq!(
        chat.finish_ai_turn(service_request(1, "chat-service-b", answer.clone()))
            .await
            .unwrap_err()
            .code(),
        Code::Aborted
    );

    sqlx::raw_sql(
        "UPDATE service_accounts SET token_hash = sha256('chat-service-a-new'::bytea),
             credential_revision = credential_revision + 1 WHERE id = 40;",
    )
    .execute(&pool)
    .await?;
    expect_service_error(
        chat.finish_ai_turn(sender(1, answer.clone()))
            .await
            .unwrap_err(),
        Code::Unauthenticated,
        "SERVICE_TOKEN_INVALID",
    );
    assert_eq!(
        chat.finish_ai_turn(service_request(1, "chat-service-a-new", answer))
            .await
            .unwrap_err()
            .code(),
        Code::Aborted
    );
    chat.cancel_ai_turn(service_request(1, "chat-service-a-new", cancel))
        .await?;
    let row_counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM chat_ai_pending), (SELECT count(*) FROM chat_messages)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(row_counts, (1, 0));
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn group_cap_includes_owner_and_removed_users_lose_access(
    pool: PgPool,
) -> anyhow::Result<()> {
    let chat = setup(&pool).await?;
    let created = chat
        .create_group(request(
            1,
            GroupRequest {
                title: "  그룹  ".into(),
                member_ids: (3..=100).collect(),
            },
        ))
        .await?
        .into_inner();
    assert_eq!(created.title, "그룹");
    let (a, b) = tokio::join!(
        chat.add_member(request(
            1,
            MemberRequest {
                room_id: created.id,
                user_id: 101
            }
        )),
        chat.add_member(request(
            1,
            MemberRequest {
                room_id: created.id,
                user_id: 102
            }
        )),
    );
    assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
    assert_eq!(
        a.err().or_else(|| b.err()).unwrap().code(),
        Code::ResourceExhausted
    );
    let member_page = chat
        .list_members(request(
            3,
            MemberPageRequest {
                room_id: created.id,
                limit: Some(1),
                ..Default::default()
            },
        ))
        .await?
        .into_inner();
    assert_eq!(
        member_page.members,
        vec![Member {
            user_id: 1,
            owner: true
        }]
    );
    assert_eq!(member_page.next_after_user_id, Some(1));
    assert_eq!(
        chat.add_member(request(
            3,
            MemberRequest {
                room_id: created.id,
                user_id: 2
            }
        ))
        .await
        .unwrap_err()
        .code(),
        Code::PermissionDenied
    );
    chat.remove_member(request(
        1,
        MemberRequest {
            room_id: created.id,
            user_id: 3,
        },
    ))
    .await?;
    assert_eq!(
        chat.send_message(sender(3, sent(created.id, "내 그룹인가?")))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    chat.add_member(request(
        1,
        MemberRequest {
            room_id: created.id,
            user_id: 2,
        },
    ))
    .await?;
    chat.send_message(sender(2, sent(created.id, "새 멤버")))
        .await?;
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn ai_permission_usage_budget_and_atomic_turns(pool: PgPool) -> anyhow::Result<()> {
    let chat = setup(&pool).await?;
    assert_eq!(
        chat.create_ai(request(
            2,
            AiRoomRequest {
                title: "AI".into(),
                folder_id: None
            }
        ))
        .await
        .unwrap_err()
        .code(),
        Code::PermissionDenied
    );
    let room_id = chat
        .create_ai(request(
            1,
            AiRoomRequest {
                title: "AI".into(),
                folder_id: None,
            },
        ))
        .await?
        .into_inner()
        .id;
    assert_eq!(
        chat.send_message(sender(1, sent(room_id, "일반 보내기")))
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
    let a = chat
        .begin_ai_turn(sender(1, sent(room_id, "  취소할 질문  ")))
        .await?
        .into_inner();
    assert!(a.history.is_empty());
    assert_eq!(a.prompt, "취소할 질문");
    assert_eq!(
        chat.begin_ai_turn(sender(1, sent(room_id, "진행 중")))
            .await
            .unwrap_err()
            .code(),
        Code::Aborted
    );
    chat.cancel_ai_turn(sender(
        1,
        AiTurnTarget {
            room_id,
            token: a.token.clone(),
        },
    ))
    .await?;
    let b = chat
        .begin_ai_turn(sender(1, sent(room_id, "보낼 질문")))
        .await?
        .into_inner();
    assert!(b.history.is_empty());
    chat.cancel_ai_turn(sender(
        1,
        AiTurnTarget {
            room_id,
            token: a.token,
        },
    ))
    .await?;
    let complete = FinishAiTurnRequest {
        room_id,
        token: b.token,
        reply: "테스트 답변".into(),
    };
    let (one, two) = tokio::join!(
        chat.finish_ai_turn(sender(1, complete.clone())),
        chat.finish_ai_turn(sender(1, complete)),
    );
    let result = one.or(two)?.into_inner();
    let prompt = result.user_message.unwrap();
    let reply = result.assistant_message.unwrap();
    assert_eq!(prompt.content, "보낼 질문");
    assert_eq!(reply.sender_user_id, None);
    let c = chat
        .begin_ai_turn(sender(1, sent(room_id, "저장하지 않을 질문")))
        .await?
        .into_inner();
    assert_eq!(c.history, vec![prompt.clone(), reply.clone()]);
    sqlx::query(
        "UPDATE chat_ai_pending SET expires_at = now() - interval '1 second' WHERE room_id = $1",
    )
    .bind(room_id)
    .execute(&pool)
    .await?;
    prune_expired(&pool).await?;
    assert_eq!(
        chat.finish_ai_turn(sender(
            1,
            FinishAiTurnRequest {
                room_id,
                token: c.token,
                reply: "늦은 응답".into()
            }
        ))
        .await
        .unwrap_err()
        .code(),
        Code::Aborted
    );
    sqlx::query("UPDATE chat_ai_budget SET attempts = 500")
        .execute(&pool)
        .await?;
    assert_eq!(
        chat.begin_ai_turn(sender(1, sent(room_id, "서버 예산 초과")))
            .await
            .unwrap_err()
            .code(),
        Code::ResourceExhausted
    );
    let attempts: (i16, i64) = sqlx::query_as("SELECT attempts, (SELECT count(*) FROM chat_ai_pending) FROM chat_ai_usage WHERE user_id = 1").fetch_one(&pool).await?;
    assert_eq!(attempts, (3, 0));
    sqlx::query("DELETE FROM user_permissions WHERE user_id = 1")
        .execute(&pool)
        .await?;
    assert_eq!(
        chat.begin_ai_turn(sender(1, sent(room_id, "권한 회수")))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    let messages = chat
        .list_messages(request(
            1,
            MessagePageRequest {
                room_id,
                ..Default::default()
            },
        ))
        .await?
        .into_inner()
        .messages;
    assert_eq!(messages, vec![prompt, reply]);
    Ok(())
}
