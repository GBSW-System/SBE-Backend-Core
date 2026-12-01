//! 초대·재설정과 세션 회수부터 서비스별 권한 목록, 개인정보 감사 및 해시 작업 한도까지 계정 RPC 경계를 검증한다.

use super::*;
use account_directory_server::AccountDirectory as DirectoryRpc;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tonic::Code;

const ADMIN: &str = "directory-admin-test";
const USER: &str = "directory-self-test";
/// 지정한 토큰을 Bearer 메타데이터에 붙여 계정 디렉터리에 보낼 gRPC 요청을 만든다.
fn request<T>(token: &str, value: T) -> Request<T> {
    let mut req = Request::new(value);
    req.metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    req
}
/// 테스트 사용자에게 한 시간 동안 유효한 세션을 만들고 전달받은 토큰의 해시를 저장한다.
async fn session(pool: &PgPool, user: i64, token: &str) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO user_sessions(user_id,token_hash,expires_at) VALUES($1,$2,now()+interval '1 hour')")
        .bind(user).bind(&Sha256::digest(token.as_bytes())[..]).execute(pool).await?;
    Ok(())
}
/// 관리자·학생·대기 중인 신입 계정과 테스트 세션을 준비해 계정 디렉터리를 반환한다.
async fn setup(pool: &PgPool) -> anyhow::Result<AccountDirectory> {
    sqlx::query("INSERT INTO users(id,name,account_type,status) VALUES(11,'담당자','TEACHER','ACTIVE'),(12,'학생','STUDENT','ACTIVE'),(13,'신입','STUDENT','PENDING')")
        .execute(pool).await?;
    sqlx::query("INSERT INTO user_permissions(user_id,permission_id) SELECT 11,id FROM permissions WHERE code IN ('core.accounts.manage','core.access.manage','core.private.manage')")
        .execute(pool).await?;
    session(pool, 11, ADMIN).await?;
    session(pool, 12, USER).await?;
    Ok(AccountDirectory::new(
        Database::from_pool(pool.clone()),
        crate::authentication::password_hash_slots(),
    ))
}
/// 대상 사용자와 로그인 ID를 지정한 초대 티켓 발급 메시지를 만든다.
fn invitation(target: i64) -> IssueTicketRequest {
    IssueTicketRequest {
        user_id: target,
        purpose: TicketPurpose::Invite as i32,
        login_id: Some("new-student".into()),
    }
}
/// 토큰·티켓 목적·새 비밀번호를 담은 일회용 티켓 사용 요청을 만든다.
fn redeem(token: &str, k: TicketPurpose) -> Request<RedeemTicketRequest> {
    Request::new(RedeemTicketRequest {
        token: token.into(),
        purpose: k as i32,
        new_password: "classroom-testing-passphrase".into(),
    })
}
/// 티켓 용도와 단일 사용 규칙이 적용되고 비밀번호 재설정 후 기존 세션이 폐기되는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn ticket_purpose_single_use_reset_and_session_revocation(
    pool: PgPool,
) -> anyhow::Result<()> {
    let d = setup(&pool).await?;
    assert_eq!(
        d.issue_ticket(request(USER, invitation(13)))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    let ticket = d
        .issue_ticket(request(ADMIN, invitation(13)))
        .await?
        .into_inner();
    assert_eq!(
        d.redeem_ticket(redeem(&ticket.token, TicketPurpose::Reset))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    let (a, b) = tokio::join!(
        d.redeem_ticket(redeem(&ticket.token, TicketPurpose::Invite)),
        d.redeem_ticket(redeem(&ticket.token, TicketPurpose::Invite))
    );
    let outcomes = [
        a.map(|_| ()).map_err(|e| e.code()),
        b.map(|_| ()).map_err(|e| e.code()),
    ];
    assert!(
        outcomes.contains(&Ok(())) && outcomes.contains(&Err(Code::Unauthenticated)),
        "{outcomes:?}"
    );
    let encoded: String =
        sqlx::query_scalar("SELECT password_hash FROM user_credentials WHERE user_id=13")
            .fetch_one(&pool)
            .await?;
    assert!(crate::authentication::verify(
        b"classroom-testing-passphrase",
        &encoded
    ));
    for name in ["missing", "new-student"] {
        d.request_password_reset(Request::new(ResetRequest {
            login_id: name.into(),
        }))
        .await?;
    }
    let page = d
        .list_reset_requests(request(ADMIN, PageRequest::default()))
        .await?
        .into_inner();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, 13);
    assert!(page.items[0].reset_requested_at.is_some());
    d.dismiss_reset_request(request(ADMIN, UserTarget { user_id: Some(13) }))
        .await?;
    assert!(
        d.list_reset_requests(request(ADMIN, PageRequest::default()))
            .await?
            .into_inner()
            .items
            .is_empty()
    );
    sqlx::query("UPDATE password_reset_requests SET requested_at=now()-interval '25 hours'")
        .execute(&pool)
        .await?;
    d.request_password_reset(Request::new(ResetRequest {
        login_id: "new-student".into(),
    }))
    .await?;
    assert_eq!(
        d.list_reset_requests(request(ADMIN, PageRequest::default()))
            .await?
            .into_inner()
            .items
            .len(),
        1
    );
    let r = d
        .issue_ticket(request(
            ADMIN,
            IssueTicketRequest {
                user_id: 13,
                purpose: TicketPurpose::Reset as i32,
                login_id: None,
            },
        ))
        .await?
        .into_inner();
    session(&pool, 13, "fresh-user").await?;
    d.redeem_ticket(redeem(&r.token, TicketPurpose::Reset))
        .await?;
    assert_eq!(
        d.get_user(request("fresh-user", UserTarget::default()))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    session(&pool, 13, "fresh-user-2").await?;
    let change = |old: &str| {
        request(
            "fresh-user-2",
            PasswordChange {
                current_password: old.into(),
                new_password: "subsequent-test-password".into(),
            },
        )
    };
    assert_eq!(
        d.change_password(change("incorrect"))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    let issuer_link:bool=sqlx::query_scalar("SELECT EXISTS (SELECT FROM audit_logs done JOIN audit_logs issued ON issued.data->>'ticketId'=done.data->>'ticketId'
        WHERE done.action='password.reset' AND done.actor_type='ANONYMOUS' AND done.actor_user_id IS NULL AND done.data->>'issuerUserId'='11' AND issued.action='password.reset_issued')")
        .fetch_one(&pool).await?;
    assert!(issuer_link);
    sqlx::query("UPDATE password_change_attempts SET attempts=5 WHERE user_id=13")
        .execute(&pool)
        .await?;
    assert_eq!(
        d.change_password(change("classroom-testing-passphrase"))
            .await
            .unwrap_err()
            .code(),
        Code::ResourceExhausted
    );
    sqlx::query(
        "UPDATE password_change_attempts SET expires_at=now()-interval '1 second' WHERE user_id=13",
    )
    .execute(&pool)
    .await?;
    d.change_password(change("classroom-testing-passphrase"))
        .await?;
    let pwd: String =
        sqlx::query_scalar("SELECT password_hash FROM user_credentials WHERE user_id=13")
            .fetch_one(&pool)
            .await?;
    assert!(crate::authentication::verify(
        b"subsequent-test-password",
        &pwd
    ));
    Ok(())
}
/// 권한을 잃은 발급자의 티켓과 만료된 초대 티켓으로는 계정을 활성화할 수 없는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn revoked_issuer_or_expired_invite_cannot_activate(pool: PgPool) -> anyhow::Result<()> {
    let d = setup(&pool).await?;
    let expired = d
        .issue_ticket(request(ADMIN, invitation(13)))
        .await?
        .into_inner();
    sqlx::query("UPDATE account_tickets SET expires_at=now()-interval '1 minute'")
        .execute(&pool)
        .await?;
    assert_eq!(
        d.redeem_ticket(redeem(&expired.token, TicketPurpose::Invite))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    let ticket = d
        .issue_ticket(request(ADMIN, invitation(13)))
        .await?
        .into_inner();
    sqlx::query("UPDATE user_permissions SET effect='DENY' WHERE user_id=11 AND permission_id=(SELECT id FROM permissions WHERE code='core.accounts.manage')").execute(&pool).await?;
    assert_eq!(
        d.redeem_ticket(redeem(&ticket.token, TicketPurpose::Invite))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM user_credentials WHERE user_id=13")
            .fetch_one(&pool)
            .await?,
        0
    );
    Ok(())
}
/// 환경설정과 사용자 변경의 리비전 충돌, 개인정보 접근 범위 및 접근 감사 기록을 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn preferences_private_scope_audit_and_account_revision(pool: PgPool) -> anyhow::Result<()> {
    let d = setup(&pool).await?;
    let pref = || {
        request(
            USER,
            PreferenceChange {
                expected_revision: Some(0),
                notifications: Some(false),
                timezone: Some("UTC".into()),
                ..Default::default()
            },
        )
    };
    assert!(
        d.get_preferences(request(USER, ()))
            .await?
            .into_inner()
            .notifications
    );
    let saved = d.update_preferences(pref()).await?.into_inner();
    assert!(!saved.notifications);
    assert_eq!(saved.revision, 1);
    assert_eq!(
        d.update_preferences(pref()).await.unwrap_err().code(),
        Code::Aborted
    );
    let private = d
        .update_private_profile(request(
            USER,
            PrivateChange {
                expected_revision: Some(0),
                phone_number: Some("010-1234-0000".into()),
                ..Default::default()
            },
        ))
        .await?
        .into_inner();
    assert_eq!(private.revision, 1);
    sqlx::query(
        "INSERT INTO user_private_profiles(user_id,school_email) VALUES(11,'owner@example.edu')",
    )
    .execute(&pool)
    .await?;
    let pending = d
        .update_private_profile(request(
            USER,
            PrivateChange {
                expected_revision: Some(1),
                school_email: Some("owner@example.edu".into()),
                ..Default::default()
            },
        ))
        .await?
        .into_inner();
    assert!(pending.school_email.is_none());
    assert_eq!(
        pending.pending_school_email.as_deref(),
        Some("owner@example.edu")
    );
    let approved = d
        .update_private_profile(request(
            ADMIN,
            PrivateChange {
                user_id: Some(12),
                expected_revision: Some(2),
                school_email: Some("student@example.edu".into()),
                ..Default::default()
            },
        ))
        .await?
        .into_inner();
    assert_eq!(
        approved.school_email.as_deref(),
        Some("student@example.edu")
    );
    assert!(approved.pending_school_email.is_none());
    let other = UserTarget { user_id: Some(12) };
    assert_eq!(
        d.get_private_profile(request(USER, other))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    d.get_private_profile(request(ADMIN, other)).await?;
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM audit_logs WHERE event_type='ACCESS' AND resource_type='private_profile' AND resource_id='12' AND actor_user_id=11 AND data IS NULL").fetch_one(&pool).await?;
    assert_eq!(n, 1);
    let p = d
        .list_users(request(
            ADMIN,
            PageRequest {
                query: Some("학생".into()),
                ..Default::default()
            },
        ))
        .await?
        .into_inner();
    assert_eq!(p.items.len(), 1);
    assert_eq!(p.items[0].id, 12);
    let q = UserChange {
        user_id: 12,
        expected_revision: Some(0),
        status: Some("STOPPED".into()),
        ..Default::default()
    };
    let changed = d.update_user(request(ADMIN, q.clone())).await?.into_inner();
    assert_eq!(changed.revision, 1);
    assert_eq!(
        d.update_user(request(ADMIN, q)).await.unwrap_err().code(),
        Code::Aborted
    );
    assert_eq!(
        d.get_user(request(USER, UserTarget::default()))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    let h = d
        .user_history(request(
            ADMIN,
            UserPageRequest {
                user_id: Some(12),
                after_id: None,
            },
        ))
        .await?
        .into_inner();
    assert_eq!(h.items[0].event_type, "STATUS_CHANGED");
    assert_eq!(h.items[0].previous_status.as_deref(), Some("ACTIVE"));
    assert_eq!(h.items[0].new_status.as_deref(), Some("STOPPED"));
    assert_eq!(h.items[0].revision, Some(1));
    Ok(())
}
/// 서비스별 권한을 커서로 조회해도 전역 권한이나 다른 서비스의 권한이 섞이지 않는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn service_permission_pages_only_include_the_requested_service(
    pool: PgPool,
) -> anyhow::Result<()> {
    let directory = setup(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO services(id,code,name) VALUES
             (71,'meals','급식'), (72,'timetable','시간표'), (73,'empty','신규 서비스');
         INSERT INTO permissions(service_id,code,name,is_active)
         SELECT service_id, format('service.%s.test.%s',service_id,n), '테스트 권한', n<>2
         FROM generate_series(1,21) AS n CROSS JOIN (VALUES (71),(72)) AS services(service_id)
         ORDER BY n, service_id;",
    )
    .execute(&pool)
    .await?;
    let list = |service_id, after_id| {
        directory.list_service_permissions(request(
            ADMIN,
            ServicePermissionsQuery {
                service_id,
                after_id,
            },
        ))
    };
    let first = list(71, None).await?.into_inner();
    assert_eq!(first.items.len(), 20);
    assert_eq!(first.next_after_id, first.items.last().map(|p| p.id));
    let second = list(71, first.next_after_id).await?.into_inner();
    assert_eq!(second.items.len(), 1);
    assert_eq!(second.next_after_id, None);
    for (index, permission) in first.items.iter().chain(&second.items).enumerate() {
        assert_eq!(permission.service_id, Some(71));
        assert_eq!(permission.code, format!("service.71.test.{}", index + 1));
        assert_eq!(permission.active, index != 1);
    }

    let empty = list(73, None).await?.into_inner();
    assert!(empty.items.is_empty());
    assert_eq!(empty.next_after_id, None);
    assert_eq!(list(999, None).await.unwrap_err().code(), Code::NotFound);
    assert_eq!(
        list(0, None).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    assert_eq!(
        list(71, Some(0)).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    let query = ServicePermissionsQuery {
        service_id: 999,
        after_id: None,
    };
    assert_eq!(
        directory
            .list_service_permissions(request(USER, query.clone()))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        directory
            .list_service_permissions(Request::new(query))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    Ok(())
}

/// 역할 연결과 직접 거부의 우선순위, 만료된 부여가 최종 권한 계산에 미치는 영향을 검증한다.
#[sqlx::test(migrations = "./migrations")]
async fn catalog_role_links_direct_deny_and_expiry(pool: PgPool) -> anyhow::Result<()> {
    let d = setup(&pool).await?;
    let create = |k, code: &str| {
        request(
            ADMIN,
            CatalogChange {
                kind: k as i32,
                code: Some(code.into()),
                name: Some("독서".into()),
                ..Default::default()
            },
        )
    };
    let role = d
        .save_catalog(create(CatalogKind::Role, "book.reviewer"))
        .await?
        .into_inner();
    let p = d
        .save_catalog(create(CatalogKind::Permission, "books.read"))
        .await?
        .into_inner();
    let binding = RoleBinding {
        role_id: role.id,
        permission_id: p.id,
        expected_revision: Some(0),
        assigned: Some(true),
    };
    assert_eq!(
        d.bind_role_permission(request(ADMIN, binding))
            .await?
            .into_inner()
            .revision,
        1
    );
    assert_eq!(
        d.bind_role_permission(request(ADMIN, binding))
            .await
            .unwrap_err()
            .code(),
        Code::Aborted
    );
    let list = d
        .list_role_permissions(request(
            ADMIN,
            RolePageRequest {
                role_id: role.id,
                after_id: None,
            },
        ))
        .await?
        .into_inner();
    assert_eq!(list.items[0].id, p.id);
    sqlx::query("INSERT INTO user_roles(user_id,role_id) VALUES(12,$1)")
        .bind(role.id)
        .execute(&pool)
        .await?;
    let effective = || request(USER, UserPageRequest::default());
    assert_eq!(
        d.effective_permissions(effective())
            .await?
            .into_inner()
            .items[0]
            .source,
        "ROLE"
    );
    sqlx::query("INSERT INTO user_permissions(user_id,permission_id,effect,expires_at) VALUES(12,$1,'DENY',now()+interval '1 hour')").bind(p.id).execute(&pool).await?;
    let override_ = d
        .effective_permissions(effective())
        .await?
        .into_inner()
        .items
        .remove(0);
    assert_eq!(override_.effect, "DENY");
    assert!(override_.expires_at.is_some());
    sqlx::query("UPDATE user_permissions SET assigned_at=now()-interval '2 hours',expires_at=now()-interval '1 hour' WHERE user_id=12").execute(&pool).await?;
    assert_eq!(
        d.effective_permissions(effective())
            .await?
            .into_inner()
            .items[0]
            .source,
        "ROLE"
    );
    let system_id: i64 =
        sqlx::query_scalar("SELECT id FROM permissions WHERE code='core.access.manage'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        d.save_catalog(request(
            ADMIN,
            CatalogChange {
                id: Some(system_id),
                kind: CatalogKind::Permission as i32,
                expected_revision: Some(0),
                active: Some(false),
                ..Default::default()
            }
        ))
        .await
        .unwrap_err()
        .code(),
        Code::PermissionDenied
    );
    Ok(())
}

/// 계정 관리 권한만 가진 사용자의 특권 계정 재설정과 일반 사용자의 다른 계정 세션 회수가 제한되는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn directory_managers_cannot_reset_privileged_accounts_and_members_only_revoke_their_sessions(
    pool: PgPool,
) -> anyhow::Result<()> {
    let d = setup(&pool).await?;
    sqlx::query("INSERT INTO user_permissions(user_id,permission_id) SELECT 12,id FROM permissions WHERE code='core.accounts.manage'").execute(&pool).await?;
    assert_eq!(
        d.issue_ticket(request(USER, invitation(11)))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    let admin_session: i64 =
        sqlx::query_scalar("SELECT public_id FROM user_sessions WHERE user_id=11")
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        d.revoke_sessions(request(
            USER,
            RevokeRequest {
                session_id: Some(admin_session),
                user_id: None
            }
        ))
        .await
        .unwrap_err()
        .code(),
        Code::NotFound
    );
    let sessions = d
        .list_sessions(request(USER, SessionPageRequest::default()))
        .await?
        .into_inner();
    assert_eq!(sessions.items.len(), 1);
    assert!(sessions.items[0].current);
    d.revoke_sessions(request(
        USER,
        RevokeRequest {
            session_id: Some(sessions.items[0].id),
            user_id: None,
        },
    ))
    .await?;
    assert_eq!(
        d.list_sessions(request(USER, SessionPageRequest::default()))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    d.get_user(request(ADMIN, UserTarget::default())).await?;
    Ok(())
}

/// 해시 슬롯을 모두 점유했을 때 로그인·티켓 사용이 함께 거부되고 티켓은 나중에도 사용할 수 있는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn full_shared_hash_budget_rejects_login_and_redeem_without_consuming_ticket(
    pool: PgPool,
) -> anyhow::Result<()> {
    use crate::{
        authentication::AuthenticationHandler,
        rpc::security::{LoginRequest, authentication_server::Authentication},
    };
    let directory = setup(&pool).await?;
    let login = AuthenticationHandler::new(directory.db.clone(), directory.hash_slots.clone());
    let ticket = directory
        .issue_ticket(request(ADMIN, invitation(13)))
        .await?
        .into_inner();
    let attempts = directory.hash_slots.clone().try_acquire_many_owned(4)?;
    let overloaded = login
        .login(Request::new(LoginRequest {
            login_id: "new-student".into(),
            password: "fixture".into(),
        }))
        .await
        .unwrap_err();
    assert_eq!(overloaded.code(), Code::ResourceExhausted);
    let overloaded = directory
        .redeem_ticket(redeem(&ticket.token, TicketPurpose::Invite))
        .await
        .unwrap_err();
    assert_eq!(overloaded.code(), Code::ResourceExhausted);
    let credentials: i64 =
        sqlx::query_scalar("SELECT count(*) FROM user_credentials WHERE user_id=13")
            .fetch_one(&pool)
            .await?;
    assert_eq!(credentials, 0);
    drop(attempts);
    directory
        .redeem_ticket(redeem(&ticket.token, TicketPurpose::Invite))
        .await?;
    Ok(())
}
