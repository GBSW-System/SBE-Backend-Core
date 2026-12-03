//! 알림의 수신자 격리, 공지 권한과 리비전 동시성 검증.

use super::*;
use sqlx::PgPool;
use tonic::Code;

fn request<T>(token: &str, body: T) -> Request<T> {
    let mut request = Request::new(body);
    request
        .metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    request
}

async fn fixture(pool: &PgPool) -> anyhow::Result<CommunicationsHandler> {
    sqlx::raw_sql(
        "INSERT INTO users(id,name,account_type,status) VALUES
            (7001,'담당자','TEACHER','ACTIVE'),(7002,'학생 1','STUDENT','ACTIVE'),
            (7003,'학생 2','STUDENT','ACTIVE'),(7004,'정지 계정','OTHER','STOPPED');
         INSERT INTO user_sessions(user_id,token_hash,expires_at)
            SELECT id,sha256(convert_to('notice-user-' || id,'UTF8')),now() + interval '1 hour' FROM users WHERE id BETWEEN 7001 AND 7004;
         INSERT INTO user_permissions(user_id,permission_id)
            SELECT 7001,id FROM permissions WHERE code IN('core.announcements.manage','core.services.manage');
         INSERT INTO services(id,code,name,status) VALUES
            (701,'communicator-a','서비스 A','ACTIVE'), (702,'communicator-b','서비스 B','ACTIVE');
         INSERT INTO service_accounts(id,service_id,client_id,name,status,token_hash)
            VALUES (701,701,'notice-a','발송 A','ACTIVE',sha256('notice-a'::bytea)),
                   (702,702,'notice-b','발송 B','ACTIVE',sha256('notice-b'::bytea)),
                   (703,701,'notice-no-scope','권한 없음','ACTIVE',sha256('notice-no-scope'::bytea));
         INSERT INTO service_account_permissions(service_account_id,permission_id)
            SELECT a.id,p.id FROM service_accounts a CROSS JOIN permissions p
            WHERE a.id IN (701,702) AND p.code='service-account.notifications.send';
         INSERT INTO academic_years(year,start_date,end_date)
            VALUES(2030,(now() AT TIME ZONE 'Asia/Seoul')::date-30,(now() AT TIME ZONE 'Asia/Seoul')::date+30);
         INSERT INTO student_profiles(user_id,student_id) VALUES(7002,'notice-1'),(7003,'notice-2');
         INSERT INTO teacher_profiles(user_id) VALUES(7001);
         INSERT INTO school_classes(id,academic_year,grade,class_number,homeroom_teacher_id)
            VALUES(703,2030,1,1,7001),(704,2030,1,2,NULL);
         INSERT INTO enrollments(id,student_id,academic_year,class_id,placement_revision)
            VALUES(701,7002,2030,703,1),(702,7003,2030,704,1);
         INSERT INTO enrollment_placement_history(enrollment_id,revision,class_id,status,effective_date)
            VALUES(701,1,703,'ENROLLED',(now() AT TIME ZONE 'Asia/Seoul')::date-1),
                  (702,1,704,'ENROLLED',(now() AT TIME ZONE 'Asia/Seoul')::date-1);
         INSERT INTO service_roster_scopes(service_id,class_id) VALUES(701,703);
         INSERT INTO school_clubs(id,code,name,advisor_id) VALUES(7001,'test-club','테스트 동아리',7001);
         INSERT INTO school_club_members(club_id,user_id,academic_year) VALUES(7001,7002,2030);",
    ).execute(pool).await?;
    Ok(CommunicationsHandler::new(Database::from_pool(
        pool.clone(),
    )))
}

fn type_write(service_id: i64) -> NotificationTypeWrite {
    NotificationTypeWrite {
        service_id,
        type_code: "submission.graded".into(),
        label: "채점 완료".into(),
        active: Some(true),
        recipients: "SCOPED_STUDENTS".into(),
        expected_revision: Some(0),
    }
}

fn send(recipient: i64, key: &str) -> SendNotificationRequest {
    SendNotificationRequest {
        recipient_user_id: recipient,
        type_code: "submission.graded".into(),
        resource_id: "123".into(),
        idempotency_key: key.into(),
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn scoped_send_replays_and_only_the_recipient_can_read(pool: PgPool) -> anyhow::Result<()> {
    let rpc = fixture(&pool).await?;
    assert_eq!(
        rpc.send_notification(request("notice-a", send(7002, "result-123")))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        rpc.save_notification_type(request("notice-user-7002", type_write(701)))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    rpc.save_notification_type(request("notice-user-7001", type_write(701)))
        .await?;
    assert_eq!(
        rpc.send_notification(request("notice-no-scope", send(7002, "result-123")))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        rpc.send_notification(request("notice-a", send(7003, "result-123")))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        rpc.send_notification(request("notice-a", send(7004, "result-123")))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );

    let (one, two) = tokio::join!(
        rpc.send_notification(request("notice-a", send(7002, "result-123"))),
        rpc.send_notification(request("notice-a", send(7002, "result-123"))),
    );
    let id = one?.into_inner().id;
    assert_eq!(two?.into_inner().id, id);
    let mut changed = send(7002, "result-123");
    changed.resource_id = "different".into();
    assert_eq!(
        rpc.send_notification(request("notice-a", changed))
            .await
            .unwrap_err()
            .code(),
        Code::Aborted
    );
    assert!(
        rpc.list_notifications(request(
            "notice-user-7003",
            NotificationPageRequest::default()
        ))
        .await?
        .into_inner()
        .items
        .is_empty()
    );
    assert_eq!(
        rpc.read_notification(request("notice-user-7003", NotificationId { id }))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    let unread = rpc
        .count_unread(request("notice-user-7002", ()))
        .await?
        .into_inner();
    assert_eq!(unread.count, 1);
    rpc.read_notification(request("notice-user-7002", NotificationId { id }))
        .await?;
    rpc.read_notification(request("notice-user-7002", NotificationId { id }))
        .await?;
    assert_eq!(
        rpc.count_unread(request("notice-user-7002", ()))
            .await?
            .into_inner()
            .count,
        0
    );
    let inbox = rpc
        .list_notifications(request(
            "notice-user-7002",
            NotificationPageRequest::default(),
        ))
        .await?
        .into_inner();
    assert_eq!(inbox.items[0].label, "채점 완료");
    assert!(inbox.items[0].read_at_unix_seconds.is_some());
    sqlx::query("INSERT INTO user_preferences(user_id,notification_enabled) VALUES(7002,false)")
        .execute(&pool)
        .await?;
    assert_eq!(
        rpc.send_notification(request("notice-a", send(7002, "new-after-opt-out")))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    sqlx::query("UPDATE user_preferences SET notification_enabled=true WHERE user_id=7002")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE notification_send_usage SET send_count=1000 WHERE service_id=701")
        .execute(&pool)
        .await?;
    assert_eq!(
        rpc.send_notification(request("notice-a", send(7002, "above-budget")))
            .await
            .unwrap_err()
            .code(),
        Code::ResourceExhausted
    );
    assert_eq!(
        rpc.list_notifications(request(
            "notice-user-7002",
            NotificationPageRequest::default()
        ))
        .await?
        .into_inner()
        .items
        .len(),
        1
    );
    Ok(())
}

fn announcement(audience: &str, target_id: Option<i64>, published: bool) -> AnnouncementWrite {
    AnnouncementWrite {
        title: "공지 제목".into(),
        body: "공지 본문".into(),
        audience: audience.into(),
        target_id,
        published: Some(published),
        requires_acknowledgment: Some(true),
        ..Default::default()
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn only_audiences_can_read_and_acknowledgments_are_versioned(
    pool: PgPool,
) -> anyhow::Result<()> {
    let rpc = fixture(&pool).await?;
    let draft = rpc
        .create_announcement(request(
            "notice-user-7001",
            announcement("CLASS", Some(703), false),
        ))
        .await?
        .into_inner();
    let member = "notice-user-7002";
    let stranger = "notice-user-7003";
    let admin = "notice-user-7001";
    let query = AnnouncementQuery {
        id: draft.id,
        admin: false,
    };
    assert_eq!(
        rpc.get_announcement(request(member, query))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    assert_eq!(
        rpc.get_announcement(request(
            member,
            AnnouncementQuery {
                admin: true,
                ..query
            }
        ))
        .await
        .unwrap_err()
        .code(),
        Code::PermissionDenied
    );

    let change = AnnouncementWrite {
        id: Some(draft.id),
        expected_revision: Some(1),
        ..announcement("CLASS", Some(703), true)
    };
    let (a, b) = tokio::join!(
        rpc.update_announcement(request(admin, change.clone())),
        rpc.update_announcement(request(admin, change))
    );
    assert!(a.is_ok() ^ b.is_ok());
    let rejected = if a.is_err() {
        a.unwrap_err()
    } else {
        b.unwrap_err()
    };
    assert_eq!(rejected.code(), Code::Aborted);
    assert_eq!(
        rpc.get_announcement(request(member, query))
            .await?
            .into_inner()
            .revision,
        2
    );
    assert_eq!(
        rpc.get_announcement(request(stranger, query))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    let ack = AcknowledgmentWrite {
        id: draft.id,
        revision: 2,
    };
    assert_eq!(
        rpc.acknowledge_announcement(request(stranger, ack))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    rpc.acknowledge_announcement(request(member, ack)).await?;
    rpc.acknowledge_announcement(request(member, ack)).await?;
    let ack_list = rpc
        .list_acknowledgments(request(
            admin,
            AcknowledgmentPageRequest {
                id: draft.id,
                ..Default::default()
            },
        ))
        .await?
        .into_inner();
    assert_eq!(ack_list.items.len(), 1);
    assert_eq!(ack_list.items[0].user_id, 7002);

    let change = AnnouncementWrite {
        id: Some(draft.id),
        expected_revision: Some(2),
        ..announcement("CLUB", Some(7001), true)
    };
    rpc.update_announcement(request(admin, change)).await?;
    let current = rpc
        .get_announcement(request(member, query))
        .await?
        .into_inner();
    assert_eq!(current.revision, 3);
    assert!(current.acknowledged_at_unix_seconds.is_none());
    assert_eq!(
        rpc.acknowledge_announcement(request(member, ack))
            .await
            .unwrap_err()
            .code(),
        Code::Aborted
    );
    let history = rpc
        .list_announcement_revisions(request(
            admin,
            AnnouncementRevisionPageRequest {
                id: draft.id,
                limit: Some(2),
                ..Default::default()
            },
        ))
        .await?
        .into_inner();
    assert_eq!(history.next_before_revision, Some(2));
    assert_eq!(
        history.items.iter().map(|v| v.revision).collect::<Vec<_>>(),
        [3, 2]
    );
    sqlx::query("UPDATE school_club_members SET left_at=now() WHERE club_id=7001 AND user_id=7002")
        .execute(&pool)
        .await?;
    assert_eq!(
        rpc.get_announcement(request(member, query))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    Ok(())
}
