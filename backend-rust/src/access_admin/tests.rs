//! 역할·직접 권한의 실제 접근 효과와 만료, 재시도, 감사 기록 롤백을 PostgreSQL에서 검증한다.

use super::*;
use crate::database::ConfigurationAction;
use sqlx::PgPool;
use tonic::Code;

/// 작업자 세션과 요청 본문을 권한 관리 핸들러에 전달할 gRPC 요청으로 만든다.
fn request<T>(user: i64, body: T) -> Request<T> {
    let mut req = Request::new(body);
    req.metadata_mut().insert(
        "authorization",
        format!("Bearer access-test-{user}").parse().unwrap(),
    );
    req.metadata_mut().insert(
        "x-request-id",
        "550e8400-e29b-41d4-a716-446655440000".parse().unwrap(),
    );
    req
}

/// 테스트 사용자의 역할 부여 여부를 바꿀 요청을 만든다.
fn role(actor: i64, assigned: bool) -> Request<SetUserRoleRequest> {
    request(
        actor,
        SetUserRoleRequest {
            user_id: 22,
            role_id: 91,
            assigned: Some(assigned),
            expires_at_unix_seconds: None,
        },
    )
}

/// 직접 권한의 허용·거부·해제를 선택한 사용자의 요청으로 만든다.
fn permission(actor: i64, effect: PermissionOverride) -> Request<SetUserPermissionRequest> {
    request(
        actor,
        SetUserPermissionRequest {
            user_id: 22,
            permission_id: 81,
            effect: effect as i32,
            expires_at_unix_seconds: None,
        },
    )
}

/// 지정한 감사 조회 세션으로 권한 변경 기록 페이지를 요청한다.
fn audit(
    actor: i64,
    user_id: Option<i64>,
    before_id: Option<i64>,
) -> Request<ListAccessAuditRequest> {
    request(actor, ListAccessAuditRequest { user_id, before_id })
}

/// 테스트 사용자의 서비스 설정 읽기 권한을 DB에서 실제로 판정한다.
async fn can_read(db: &Database) -> anyhow::Result<bool> {
    let hash = bearer_hash(request(22, ()).metadata())?;
    Ok(db
        .configuration_access(&hash, 51, ConfigurationAction::Read)
        .await?
        .unwrap()
        .1)
}

/// 역할과 직접 권한 변경이 후속 접근 판정에 적용되고 감사 기록에 실제 작업자가 남는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("access"))]
async fn changes_affect_live_permissions_and_record_actor(pool: PgPool) -> anyhow::Result<()> {
    let db = Database::from_pool(pool);
    let api = AccessAdminHandler::new(db.clone());
    assert!(!can_read(&db).await?);
    api.set_user_role(role(21, true)).await?;
    assert!(can_read(&db).await?);
    api.set_user_permission(permission(21, PermissionOverride::Deny))
        .await?;
    assert!(!can_read(&db).await?);
    api.set_user_permission(permission(21, PermissionOverride::Clear))
        .await?;
    assert!(can_read(&db).await?);
    api.set_user_role(role(21, false)).await?;
    assert!(!can_read(&db).await?);

    let entries = api
        .list_access_audit(audit(23, Some(22), None))
        .await?
        .into_inner()
        .entries;
    let actions: Vec<_> = entries
        .iter()
        .map(|e| (e.action.as_str(), e.resource_id))
        .collect();
    assert_eq!(
        actions,
        [
            ("role.revoked", 91),
            ("permission.cleared", 81),
            ("permission.denied", 81),
            ("role.granted", 91)
        ]
    );
    for entry in entries {
        assert_eq!((entry.actor_user_id, entry.user_id), (21, 22));
        assert_eq!(entry.request_id, "550e8400-e29b-41d4-a716-446655440000");
    }
    assert!(
        api.list_access_audit(audit(23, Some(21), None))
            .await?
            .into_inner()
            .entries
            .is_empty()
    );
    Ok(())
}

/// 권한 변경과 감사 열람에 각기 다른 권한이 필요하고 한쪽 권한만 가진 사용자의 접근이 제한되는지 검증한다.
#[sqlx::test(migrations = "./migrations", fixtures("access"))]
async fn manager_and_auditor_capabilities_are_independent(pool: PgPool) -> anyhow::Result<()> {
    let api = AccessAdminHandler::new(Database::from_pool(pool.clone()));
    assert_eq!(
        api.set_user_role(role(23, true)).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert_eq!(
        api.list_access_audit(audit(21, None, None))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        api.set_user_role(role(99, true)).await.unwrap_err().code(),
        Code::Unauthenticated
    );

    // 관리자 권한을 역할로 위임해도, 활성 직접 거부가 우선한다.
    sqlx::query("INSERT INTO role_permissions (role_id, permission_id) SELECT 91,id FROM permissions WHERE code='core.access.manage'")
        .execute(&pool).await?;
    api.set_user_role(role(21, true)).await?;
    api.set_user_permission(permission(22, PermissionOverride::Allow))
        .await?;
    let manage: i64 =
        sqlx::query_scalar("SELECT id FROM permissions WHERE code='core.access.manage'")
            .fetch_one(&pool)
            .await?;
    api.set_user_permission(request(
        21,
        SetUserPermissionRequest {
            user_id: 22,
            permission_id: manage,
            effect: PermissionOverride::Deny as i32,
            expires_at_unix_seconds: None,
        },
    ))
    .await?;
    assert_eq!(
        api.set_user_permission(permission(22, PermissionOverride::Clear))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    Ok(())
}

/// 같은 권한 부여가 동시에 재전송될 때와 만료된 부여를 갱신할 때 실제 변경 및 감사 건수를 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("access"))]
async fn concurrent_replays_and_expired_grants(pool: PgPool) -> anyhow::Result<()> {
    let db = Database::from_pool(pool.clone());
    let api = AccessAdminHandler::new(db.clone());
    let (left, right) = tokio::join!(
        api.set_user_role(role(21, true)),
        api.set_user_role(role(21, true))
    );
    left?;
    right?;
    api.set_user_permission(permission(21, PermissionOverride::Allow))
        .await?;
    api.set_user_permission(permission(21, PermissionOverride::Allow))
        .await?;
    let entries = api
        .list_access_audit(audit(23, None, None))
        .await?
        .into_inner()
        .entries;
    assert_eq!(entries.len(), 2);

    // 만료된 지정은 같은 ALLOW라도 다시 부여해야 효력이 생긴다.
    sqlx::query("UPDATE user_permissions SET assigned_at=now()-interval '2 days', expires_at=now()-interval '1 day' WHERE user_id=22")
        .execute(&pool).await?;
    api.set_user_role(role(21, false)).await?;
    assert!(!can_read(&db).await?);
    api.set_user_permission(permission(21, PermissionOverride::Allow))
        .await?;
    assert!(can_read(&db).await?);
    let entries = api
        .list_access_audit(audit(23, None, None))
        .await?
        .into_inner()
        .entries;
    assert_eq!(entries.len(), 4);
    Ok(())
}

/// 감사 로그 저장에 실패하면 같은 트랜잭션의 권한 부여도 되돌려지는지 검증한다.
#[sqlx::test(migrations = "./migrations", fixtures("access"))]
async fn audit_failure_rolls_back_the_grant(pool: PgPool) -> anyhow::Result<()> {
    let db = Database::from_pool(pool.clone());
    sqlx::query("ALTER TABLE audit_logs ADD CHECK (action <> 'role.granted')")
        .execute(&pool)
        .await?;
    let api = AccessAdminHandler::new(db.clone());
    assert_eq!(
        api.set_user_role(role(21, true)).await.unwrap_err().code(),
        Code::Internal
    );
    assert!(!can_read(&db).await?);
    Ok(())
}

/// 커서 페이지에서 권한 감사 대상이 아닌 유형의 이벤트가 결과에 섞이지 않는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("access"))]
async fn audit_cursor_excludes_other_event_types(pool: PgPool) -> anyhow::Result<()> {
    let api = AccessAdminHandler::new(Database::from_pool(pool.clone()));
    for index in 0..21 {
        api.set_user_role(role(21, index % 2 == 0)).await?;
    }
    sqlx::query("INSERT INTO audit_logs (actor_type,event_type,action,result) VALUES ('SYSTEM','SECURITY','test','SUCCESS')")
        .execute(&pool).await?;
    let first = api
        .list_access_audit(audit(23, None, None))
        .await?
        .into_inner();
    assert_eq!(first.entries.len(), 20);
    assert_eq!(
        first.next_before_id,
        first.entries.last().map(|entry| entry.id)
    );
    let end = api
        .list_access_audit(audit(23, None, first.next_before_id))
        .await?
        .into_inner();
    assert_eq!(end.entries.len(), 1);
    assert!(end.entries[0].id < first.next_before_id.unwrap());
    assert!(end.next_before_id.is_none());
    Ok(())
}

/// 이전 형식의 유효한 감사 행은 돌려주고 해석할 수 없는 행은 건너뛰는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("access"))]
async fn audit_keeps_usable_legacy_changes_and_skips_malformed_rows(
    pool: PgPool,
) -> anyhow::Result<()> {
    // 구버전 데이터도 작업자, 요청, 대상 식별자가 정상인 변경은 계속 조회한다.
    sqlx::query(
        r#"INSERT INTO audit_logs (actor_type, event_type, action, result, resource_type,
                actor_user_id, request_id, resource_id, data)
           SELECT 'USER', 'ADMINISTRATIVE', 'role.granted', 'SUCCESS', 'role',
                  actor, CASE WHEN has_request THEN 'a86cef73-43d5-4290-ace0-c471e2992c71' END,
                  resource, data::jsonb FROM (VALUES
              (21, true,  '90', '{"user_id":"22"}'),
              (21, true,  '91', '{}'),
              (21, true,  '91', '{"user_id":"unknown"}'),
              (21, true,  '91', '{"user_id":9223372036854775808}'),
              (21, true,  'old-role', '{"user_id":22}'),
              (21, true,  '9223372036854775808', '{"user_id":22}'),
              (NULL, true, '91', '{"user_id":22}'),
              (21, false, '91', '{"user_id":22}')
           ) AS legacy(actor, has_request, resource, data)"#,
    )
    .execute(&pool)
    .await?;
    let api = AccessAdminHandler::new(Database::from_pool(pool));
    api.set_user_role(role(21, true)).await?;
    for user_filter in [None, Some(22)] {
        let page = api
            .list_access_audit(audit(23, user_filter, None))
            .await?
            .into_inner();
        assert_eq!(
            page.entries
                .iter()
                .map(|e| e.resource_id)
                .collect::<Vec<_>>(),
            [91, 90]
        );
        assert_eq!(
            page.entries[1].request_id,
            "a86cef73-43d5-4290-ace0-c471e2992c71"
        );
        assert!(page.next_before_id.is_none());
    }
    Ok(())
}

/// 역할과 직접 권한의 만료 시각을 지정하거나 연장할 수 있고 같은 요청을 다시 보내도 만료가 밀리지 않는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("access"))]
async fn role_and_override_can_set_and_extend_expiry_without_replay_drift(
    pool: PgPool,
) -> anyhow::Result<()> {
    let api = AccessAdminHandler::new(Database::from_pool(pool.clone()));
    let end = OffsetDateTime::now_utc().unix_timestamp() + 3600;
    let timed = |until| {
        let mut req = role(21, true);
        req.get_mut().expires_at_unix_seconds = Some(until);
        req
    };
    api.set_user_role(timed(end)).await?;
    api.set_user_role(timed(end)).await?;
    api.set_user_role(role(21, true)).await?;
    let stored:i64=sqlx::query_scalar("SELECT extract(epoch FROM expires_at)::bigint FROM user_roles WHERE user_id=22 AND role_id=91").fetch_one(&pool).await?;
    assert_eq!(stored, end);
    assert_eq!(
        api.list_access_audit(audit(23, None, None))
            .await?
            .into_inner()
            .entries
            .len(),
        1
    );
    let audit_entry = api
        .list_access_audit(audit(23, None, None))
        .await?
        .into_inner()
        .entries
        .remove(0);
    assert_eq!(audit_entry.expires_at_unix_seconds, Some(end));
    api.set_user_role(timed(end + 100)).await?;
    let mut req = permission(21, PermissionOverride::Deny);
    req.get_mut().expires_at_unix_seconds = Some(end);
    api.set_user_permission(req).await?;
    let stored:i64=sqlx::query_scalar("SELECT extract(epoch FROM expires_at)::bigint FROM user_permissions WHERE user_id=22 AND permission_id=81").fetch_one(&pool).await?;
    assert_eq!(stored, end);
    assert_eq!(
        api.set_user_role(timed(1)).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    Ok(())
}

/// 한시적 관리자는 관리 권한의 직접·역할 경로를 갱신할 수 없고 일반 권한만 자기 기한까지 위임한다.
#[sqlx::test(migrations = "./migrations", fixtures("access"))]
async fn temporary_manager_delegation_is_bounded(pool: PgPool) -> anyhow::Result<()> {
    let manager_id: i64 = sqlx::query_scalar(
        "SELECT id FROM permissions WHERE code='core.access.manage' AND service_id IS NULL",
    )
    .fetch_one(&pool)
    .await?;
    let end:i64=sqlx::query_scalar("UPDATE user_permissions SET expires_at=statement_timestamp()+interval '1 hour' WHERE user_id=21 AND permission_id=$1 RETURNING floor(extract(epoch FROM expires_at))::bigint").bind(manager_id).fetch_one(&pool).await?;
    let api = AccessAdminHandler::new(Database::from_pool(pool.clone()));
    let mut delegated = permission(21, PermissionOverride::Allow);
    delegated.get_mut().expires_at_unix_seconds = Some(end - 60);
    api.set_user_permission(delegated).await?;
    let mut extension = permission(21, PermissionOverride::Allow);
    extension.get_mut().user_id = 21;
    extension.get_mut().permission_id = manager_id;
    extension.get_mut().expires_at_unix_seconds = Some(end + 60);
    assert_eq!(
        api.set_user_permission(extension).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert_eq!(
        api.set_user_role(role(21, true)).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    Ok(())
}
