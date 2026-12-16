//! PostgreSQL에서 서비스 설정의 권한, 페이지 커서, 낙관적 잠금과 복원 이력을 검증한다.

use super::{ConfigRestoreError, ConfigUpdateError, Database, ReadMode, ReadQuery, ReadResult};
use crate::registry_handler::RegistryHandler;
use crate::rpc::registry::service_registry_server::ServiceRegistry;
use crate::rpc::registry::{
    GetServiceConfigurationAtRevisionRequest, ListServiceConfigurationRevisionsRequest,
    RestoreServiceConfigurationRequest,
};
use serde_json::json;
use sqlx::PgPool;
use tonic::{Code, Request};

/// 서로 다른 결과형의 SELECT를 섞어 실행해도 순차 및 병렬 모드 모두 요청한 순서를 보존하는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("configuration_history"))]
async fn batched_selects_keep_input_order_in_both_modes(pool: PgPool) -> anyhow::Result<()> {
    let db = Database { pool };
    for mode in [ReadMode::Sequential, ReadMode::Parallel] {
        let results = db
            .read_many(
                vec![
                    ReadQuery::ServiceName("dorm".into()),
                    ReadQuery::EnrolledCount(2026),
                    ReadQuery::ServiceName("missing".into()),
                    ReadQuery::ServiceConfigurationAt {
                        service_id: 101,
                        revision: 1,
                    },
                    ReadQuery::ServiceName("oj".into()),
                ],
                mode,
            )
            .await?;
        assert!(matches!(
            results.as_slice(),
            [
                ReadResult::ServiceName(Some(dorm)),
                ReadResult::EnrolledCount(0),
                ReadResult::ServiceName(None),
                ReadResult::ServiceConfiguration(Some(version)),
                ReadResult::ServiceName(Some(oj)),
            ] if dorm == "기숙사" && version.configuration_revision == 1 && oj == "OJ"
        ));
    }
    Ok(())
}

/// 먼저 성공한 갱신을 오래된 리비전의 두 번째 요청이 덮어쓸 수 없는지 확인한다.
#[sqlx::test(migrations = "./migrations")]
async fn stale_revision_cannot_overwrite_configuration(pool: PgPool) -> anyhow::Result<()> {
    // 새 서비스의 configuration_revision 기본값은 0이다.
    let service_id: i64 = sqlx::query_scalar(
        "INSERT INTO services (code, name) VALUES ('oj','테스트 OJ') RETURNING id",
    )
    .fetch_one(&pool)
    .await?;

    // changed_by가 참조할 실제 사용자 행을 생성한다.
    let user_id: i64 = sqlx::query_scalar(
        "INSERT INTO users (name, account_type) VALUES
            ('테스트 교사','TEACHER') RETURNING id",
    )
    .fetch_one(&pool)
    .await?;

    let db = Database { pool: pool.clone() };
    let settings = json!({"max_submissions_per_minute":5});

    // 첫 번째 요청은 현재 리비전 0을 정확히 알고 있다.
    let revision = db
        .update_service_configuration(service_id, 0, Some(&settings), user_id)
        .await?;
    assert_eq!(revision, 1);

    // 이전 화면에서 읽었던 리비전 0으로 다른 값을 저장하려는 상황
    let other_settings = json!({"max_submissions_per_minute": 99});
    let retry = db
        .update_service_configuration(service_id, 0, Some(&other_settings), user_id)
        .await;

    // 여기서 오류 자체가 기대 결과이므로, 위 await 뒤에 ?를 붙이지 않았다.
    assert!(matches!(
        retry,
        Err(ConfigUpdateError::RevisionConflict {
            expected: 0,
            current: 1
        })
    ));

    // 실제값이 99로 덮어써지지 않았는지 다시 읽는다.
    let result = db.read(ReadQuery::ServiceConfiguration(service_id)).await?;
    let ReadResult::ServiceConfiguration(Some(row)) = result else {
        anyhow::bail!("등록한 서비스의 설정을 조회할 수 없습니다.");
    };
    assert_eq!(row.configuration, Some(settings));
    assert_eq!(row.configuration_revision, 1);

    // 성공한 요청 한 건만 남겨야 한다.
    let history_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM service_configuration_versions WHERE service_id = $1",
    )
    .bind(service_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(history_count, 1);

    // 현재 설정을 비워서  리비전 2를 만든다.
    let next = db
        .update_service_configuration(service_id, 1, None, user_id)
        .await?;
    assert_eq!(next, 2);

    // 현재 값이 비어있어도 리비전 1을 요청하면 당시 설정이 나와야한다.
    let old = db
        .read(ReadQuery::ServiceConfigurationAt {
            service_id,
            revision: 1,
        })
        .await?;
    let ReadResult::ServiceConfiguration(Some(old)) = old else {
        anyhow::bail!("리비전 1을 찾을 수 없습니다.");
    };

    assert_eq!(old.configuration_revision, 1);
    assert_eq!(old.configuration, row.configuration);

    Ok(())
}

/// 서비스 ID와 리비전에 테스트용 인증 헤더를 붙여 과거 설정 조회 RPC를 구성한다.
fn history_request(
    service_id: i64,
    revision: i64,
) -> Request<GetServiceConfigurationAtRevisionRequest> {
    let mut request = Request::new(GetServiceConfigurationAtRevisionRequest {
        service_id,
        revision,
    });

    request.metadata_mut().insert(
        "authorization",
        "Bearer history-test-session".parse().unwrap(),
    );

    request
}

/// 서비스별 이력을 분리하고 요청한 리비전의 설정값을 읽는지 검증한다.
#[sqlx::test(migrations = "./migrations", fixtures("configuration_history"))]
async fn history_returns_requested_revision(pool: PgPool) -> anyhow::Result<()> {
    let handler = RegistryHandler::new(Database { pool });

    // 서비스 101에 대해 리비전 번호만 바꿔 가며 같은 RPC를 호출한다.
    let read = |rev| handler.get_service_configuration_at_revision(history_request(101, rev));

    // 현재 설정을 비웠어도, 리비전 1을 요청하면 당시 값 true가 돌아와야한다.
    let old = read(1).await?.into_inner();
    assert_eq!(old.configuration_revision, 1);
    assert_eq!(old.configuration_json.as_deref(), Some("true"));

    // 리비전 2는 실제로 존재한다. 따라서 성공 응답에 JSON 필드만 비어야한다.
    let cleared = read(2).await?.into_inner();
    assert_eq!(cleared.configuration_revision, 2);
    assert_eq!(cleared.configuration_json, None);

    // 3은 아직 저장되지 않았고, 0은 이력 번호로 사용할 수 없다.
    assert_eq!(read(3).await.unwrap_err().code(), Code::NotFound);
    assert_eq!(read(0).await.unwrap_err().code(), Code::InvalidArgument);
    Ok(())
}

/// 다른 서비스의 읽기 권한만으로 대상 서비스의 과거 설정이 공개되지 않는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("configuration_history"))]
async fn history_requires_read_access_to_target_service(pool: PgPool) {
    let handler = RegistryHandler::new(Database { pool });

    // 102의 리비전 1은 존재하고 2는 없다.
    // 읽기 권한이 없는 유저는 두 경우 모두 같은 오류를 받아야한다.
    for revision in [1, 2] {
        let e = handler
            .get_service_configuration_at_revision(history_request(102, revision))
            .await
            .unwrap_err();

        assert_eq!(e.code(), Code::PermissionDenied);
    }
}

/// 다음 커서로 조회한 페이지가 이전 페이지와 겹치지 않고 마지막 페이지에서 끝나는지 검증한다.
#[sqlx::test(migrations = "./migrations", fixtures("configuration_history"))]
async fn lists_configuration_revisions_by_page(pool: PgPool) -> anyhow::Result<()> {
    let db = Database { pool };

    // 실제 저장 함수를 사용해 서비스 101의 리비전을 2에서 22까지 올린다.
    for expected in 2..22 {
        db.update_service_configuration(101, expected, None, 1)
            .await?;
    }

    let first = db.list_configuration_revisions(101, None).await?;
    assert_eq!(first.revisions, (3..=22).rev().collect::<Vec<_>>());
    assert_eq!(first.next_before_revision, Some(3));

    // 실제 첫 응답이 준 번호를 넘겨야 두 페이지 사이의 중복도 잡을 수 있다.
    let second = db
        .list_configuration_revisions(101, first.next_before_revision)
        .await?;
    assert_eq!(second.revisions, vec![2, 1]);
    assert_eq!(second.next_before_revision, None);

    // 정확히 20개 남았으면 이 페이지가 마지막이다.
    let exact = db.list_configuration_revisions(101, Some(21)).await?;
    assert_eq!(exact.revisions, (1..=20).rev().collect::<Vec<_>>());
    assert_eq!(exact.next_before_revision, None);

    // 다른 서비스의 이력이 섞이거나 첫 리비전보다 오래된 값이 나오면 안 된다.
    let other = db.list_configuration_revisions(102, None).await?;
    assert_eq!(other.revisions, vec![1]);
    assert_eq!(other.next_before_revision, None);

    let empty = db.list_configuration_revisions(101, Some(1)).await?;
    assert!(empty.revisions.is_empty());
    assert_eq!(empty.next_before_revision, None);
    Ok(())
}

/// 인증 헤더와 선택적인 리비전 커서가 담긴 목록 조회 요청을 만든다.
fn list_request(
    service_id: i64,
    before_revision: Option<i64>,
) -> Request<ListServiceConfigurationRevisionsRequest> {
    let mut request = Request::new(ListServiceConfigurationRevisionsRequest {
        service_id,
        before_revision,
    });

    // 테스트 DB에 등록된 교사 세션을 gRPC 요청 헤더에 넣는다.
    request.metadata_mut().insert(
        "authorization",
        "Bearer history-test-session".parse().unwrap(),
    );

    request
}

/// RPC 응답이 DB의 리비전 정렬과 다음 페이지 커서를 그대로 전달하는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("configuration_history"))]
async fn list_rpc_returns_pages(pool: PgPool) -> anyhow::Result<()> {
    let db = Database { pool };

    // 서비스 101은 리비전 2에서 시작한다. 22까지 올려 두 페이지를 만든다.
    for expected in 2..22 {
        db.update_service_configuration(101, expected, None, 1)
            .await?;
    }

    let handler = RegistryHandler::new(db);
    let list = |cursor| handler.list_service_configuration_revisions(list_request(101, cursor));

    let first = list(None).await?.into_inner();
    assert_eq!(first.revisions, (3..=22).rev().collect::<Vec<_>>());
    assert_eq!(first.next_before_revision, Some(3));

    // 클라이언트가 첫 응답의 커서를 넘기면 남은 리비전 2, 1을 받아야 한다.
    let second = list(first.next_before_revision).await?.into_inner();
    assert_eq!(second.revisions, vec![2, 1]);
    assert_eq!(second.next_before_revision, None);

    // 1보다 오래된 리비전은 없다. 빈 페이지도 성공 응답이다.
    let empty = list(Some(1)).await?.into_inner();
    assert!(empty.revisions.is_empty());
    assert_eq!(empty.next_before_revision, None);
    Ok(())
}

/// 이력 목록 조회가 세션 권한과 커서 범위를 검사하는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("configuration_history"))]
async fn list_rpc_checks_access_and_cursor(pool: PgPool) {
    let handler = RegistryHandler::new(Database { pool });
    let list = |id, cursor| handler.list_service_configuration_revisions(list_request(id, cursor));

    // 읽기 권한이 있는 서비스에서 0이나 음수를 직접 보내면 잘못된 요청이다.
    for cursor in [0, -1] {
        let error = list(101, Some(cursor)).await.unwrap_err();
        assert_eq!(error.code(), Code::InvalidArgument);
    }

    // 102에는 읽기 권한이 없다. 커서가 잘못됐더라도 권한 검사에서 먼저 끝난다.
    for cursor in [None, Some(0), Some(1)] {
        let error = list(102, cursor).await.unwrap_err();
        assert_eq!(error.code(), Code::PermissionDenied);
    }

    // 세션 없이 호출한 경우와 로그인했지만 권한이 없는 경우도 구분한다.
    let anonymous = Request::new(ListServiceConfigurationRevisionsRequest {
        service_id: 101,
        before_revision: None,
    });
    let error = handler
        .list_service_configuration_revisions(anonymous)
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::Unauthenticated);
}

/// 복원한 설정값과 함께 복원의 원본 리비전 및 변경자 ID가 이력에 남는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("configuration_history"))]
async fn restore_records_value_source_and_actor(pool: PgPool) -> anyhow::Result<()> {
    let db = Database { pool: pool.clone() };
    sqlx::query("INSERT INTO users (id, name, account_type) VALUES (2, '복원 유저','TEACHER')")
        .execute(&pool)
        .await?;

    // 현재 2에서 원본 1을 복원하면 3(true), 현재 3에서 원본 2를 복원하면 4(NULL).
    for (expected, source, value) in [(2, 1, Some(json!(true))), (3, 2, None)] {
        let new = db
            .restore_service_configuration(101, expected, source, 2)
            .await?;
        assert_eq!(new, expected + 1);

        let ReadResult::ServiceConfiguration(Some(current)) =
            db.read(ReadQuery::ServiceConfiguration(101)).await?
        else {
            anyhow::bail!("복원 후 현재 설정을 찾을 수 없습니다.");
        };
        assert_eq!(current.configuration_revision, new);
        assert_eq!(current.configuration, value);

        // 새 이력 행에도 값, 복원 원본 번호, 작업자 ID가 함께 저장되어야 한다.
        let history = sqlx::query_as::<_, (Option<serde_json::Value>, Option<i64>, Option<i64>)>(
            "SELECT configuration, restored_from_revision, changed_by
                 FROM service_configuration_versions WHERE service_id = 101 AND revision = $1",
        )
        .bind(new)
        .fetch_one(&pool)
        .await?;
        assert_eq!(history, (value, Some(source), Some(2)));
    }

    Ok(())
}

/// 복원 실패 뒤 현재 값과 리비전 이력이 부분적으로 변경되지 않았는지 검증한다.
#[sqlx::test(migrations = "./migrations", fixtures("configuration_history"))]
async fn restore_errors_leave_state_unchanged(pool: PgPool) -> anyhow::Result<()> {
    let db = Database { pool };

    assert!(matches!(
        db.restore_service_configuration(999, 2, 1, 1).await,
        Err(ConfigRestoreError::ServiceNotFound(999))
    ));

    // 리비전 2는 101에만 있다. 서비스 102에서는 원본을 찾을 수 없어야한다.
    assert!(matches!(
        db.restore_service_configuration(102, 1, 2, 1).await,
        Err(ConfigRestoreError::SourceRevisionNotFound {
            service_id: 102,
            revision: 2
        })
    ));

    let error = db
        .restore_service_configuration(101, 2, 1, 999)
        .await
        .unwrap_err();
    let ConfigRestoreError::Database(sqlx::Error::Database(pg)) = error else {
        anyhow::bail!("PostgreSQL 외래 키 오류를 기대했습니다 : {error:?}");
    };
    assert_eq!(pg.code().as_deref(), Some("23503"));

    let ReadResult::ServiceConfiguration(Some(current)) =
        db.read(ReadQuery::ServiceConfiguration(101)).await?
    else {
        anyhow::bail!("현재 설정을 찾을 수 없습니다.");
    };
    assert_eq!(
        (current.configuration_revision, current.configuration),
        (2, None)
    );

    let page = db.list_configuration_revisions(101, None).await?;
    assert_eq!(page.revisions, vec![2, 1]);
    Ok(())
}

/// 같은 기대 리비전을 사용한 동시 복원이 한 번만 새 이력 행을 생성하는지 확인한다.
#[sqlx::test(migrations = "./migrations", fixtures("configuration_history"))]
async fn concurrent_restores_create_one_revision(pool: PgPool) -> anyhow::Result<()> {
    let db = Database { pool };

    // 두 호출 모두 "현재 리비전이 2일 때만 복원해 달라"고 요청한다.
    let (a, b) = tokio::join!(
        db.restore_service_configuration(101, 2, 1, 1),
        db.restore_service_configuration(101, 2, 1, 1),
    );

    // 어느 요청이 먼저 끝나든 하나는 3을 받고, 다른 하나는 충돌을 받아야 한다.
    let conflict = match (a, b) {
        (Ok(3), Err(e)) | (Err(e), Ok(3)) => e,
        other => anyhow::bail!("예상과 다른 복원 결과 : {other:?}"),
    };
    assert!(matches!(
        conflict,
        ConfigRestoreError::RevisionConflict {
            expected: 2,
            current: 3
        }
    ));

    let page = db.list_configuration_revisions(101, None).await?;
    assert_eq!(page.revisions, vec![3, 2, 1]);
    Ok(())
}

/// 인증 헤더, 대상 서비스와 원본·기대 리비전을 담아 복원 RPC 요청을 만든다.
fn restore_request(
    service_id: i64,
    expected_revision: Option<i64>,
    source_revision: i64,
    authorization: Option<&'static str>,
) -> Request<RestoreServiceConfigurationRequest> {
    let mut request = Request::new(RestoreServiceConfigurationRequest {
        service_id,
        expected_revision,
        source_revision,
    });

    if let Some(value) = authorization {
        request
            .metadata_mut()
            .insert("authorization", value.parse().unwrap());
    }

    request
}

/// 쓰기 권한으로 복원한 뒤 이전 기대 번호를 재사용하면 충돌로 응답하는지 확인한다.
#[sqlx::test(
    migrations = "./migrations",
    fixtures("configuration_history", "restore_writer")
)]
async fn restore_rpc_writer_and_rejects_retry(pool: PgPool) -> anyhow::Result<()> {
    let handler = RegistryHandler::new(Database { pool: pool.clone() });
    let request = || restore_request(101, Some(2), 1, Some("Bearer restore-test-session"));

    let saved = handler
        .restore_service_configuration(request())
        .await?
        .into_inner();
    assert_eq!(saved.configuration_revision, 3);

    // 원본 작성자는 1번이지만, 새 이력의 작업자는 복원을 요청한 2번이어야한다.
    let row = sqlx::query_as::<_, (Option<i64>, Option<i64>)>(
        "SELECT changed_by, restored_from_revision FROM service_configuration_versions
             WHERE service_id = 101 AND revision = 3",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(row, (Some(2), Some(1)));

    // 현재 번호가 3이 됐으므로, expected_revision=2를 다시 보내면 충돌한다.
    let retry = handler
        .restore_service_configuration(request())
        .await
        .unwrap_err();
    assert_eq!(retry.code(), Code::Aborted);
    Ok(())
}

/// 복원 요청의 권한과 리비전 입력을 검사해 잘못된 변경을 차단하는지 확인한다.
#[sqlx::test(
    migrations = "./migrations",
    fixtures("configuration_history", "restore_writer")
)]
async fn restore_rpc_checks_access_and_input(pool: PgPool) {
    let handler = RegistryHandler::new(Database { pool });
    let writer = Some("Bearer restore-test-session");
    let reader = Some("Bearer history-test-session");

    // 서비스, 기대 리비전, 원본 리비전, 세션, 기대하는 gRPC 상태
    for (id, expected, source, auth, code) in [
        (101, Some(2), 1, None, Code::Unauthenticated),
        (101, Some(2), 1, reader, Code::PermissionDenied),
        (102, Some(1), 1, writer, Code::PermissionDenied),
        (101, None, 1, writer, Code::InvalidArgument),
        (101, Some(2), 0, writer, Code::InvalidArgument),
        (101, Some(0), 1, writer, Code::Aborted),
        (101, Some(2), 9, writer, Code::NotFound),
    ] {
        let req = restore_request(id, expected, source, auth);
        let error = handler
            .restore_service_configuration(req)
            .await
            .unwrap_err();
        assert_eq!(
            error.code(),
            code,
            "service={id}, expected={expected:?}, source={source}"
        );
    }
}

/// 같은 본문을 여러 번 복원해도 한 번만 저장하고, 한 서비스가 예산에 도달해도 다른 서비스의 기록은 계속된다.
#[sqlx::test(migrations = "./migrations", fixtures("configuration_history"))]
async fn independent_history_budgets_and_shared_bodies(pool: PgPool) -> anyhow::Result<()> {
    let db = Database { pool: pool.clone() };
    db.restore_service_configuration(101, 2, 1, 1).await?;
    db.restore_service_configuration(101, 3, 1, 1).await?;
    let bodies: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM service_configuration_documents WHERE service_id=101",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(bodies, 1);
    sqlx::query(
        "UPDATE service_configuration_budgets SET used_bytes=16777216 WHERE service_id=101",
    )
    .execute(&pool)
    .await?;
    assert!(
        db.update_service_configuration(101, 4, None, 1)
            .await
            .is_err()
    );
    let current: i64 =
        sqlx::query_scalar("SELECT configuration_revision FROM services WHERE id=101")
            .fetch_one(&pool)
            .await?;
    assert_eq!(current, 4);
    assert_eq!(db.update_service_configuration(102, 1, None, 1).await?, 2);
    Ok(())
}

/// 권한 회수와 겹친 조회·수정·복원은 같은 직렬화 순서를 따른다.
#[sqlx::test(
    migrations = "./migrations",
    fixtures("configuration_history", "restore_writer")
)]
async fn configuration_operations_recheck_after_grant_change(pool: PgPool) -> anyhow::Result<()> {
    use crate::rpc::registry::{
        GetServiceConfigurationRequest, UpdateServiceConfigurationRequest,
        update_service_configuration_request::Change,
    };
    use std::time::Duration;

    let api = RegistryHandler::new(Database { pool: pool.clone() });
    // 각 진입점이 실제로 공용 행 잠금을 기다린 뒤 최신 권한을 확인하도록 별도 트랜잭션으로 검사한다.
    for operation in ["read", "write", "restore"] {
        let mut admin = pool.begin().await?;
        let pid:i32=sqlx::query_scalar("SELECT pg_backend_pid() FROM permissions WHERE code='core.access.manage' AND service_id IS NULL FOR NO KEY UPDATE")
            .fetch_one(&mut *admin).await?;
        let request = async {
            match operation {
                "read" => {
                    let mut req = Request::new(GetServiceConfigurationRequest { service_id: 101 });
                    req.metadata_mut().insert(
                        "authorization",
                        "Bearer history-test-session".parse().unwrap(),
                    );
                    api.get_service_configuration(req).await.map(|_| ())
                }
                "write" => {
                    let mut req = Request::new(UpdateServiceConfigurationRequest {
                        service_id: 101,
                        expected_revision: Some(2),
                        change: Some(Change::ConfigurationJson("true".into())),
                    });
                    req.metadata_mut().insert(
                        "authorization",
                        "Bearer restore-test-session".parse().unwrap(),
                    );
                    api.update_service_configuration(req).await.map(|_| ())
                }
                _ => api
                    .restore_service_configuration(restore_request(
                        101,
                        Some(2),
                        1,
                        Some("Bearer restore-test-session"),
                    ))
                    .await
                    .map(|_| ()),
            }
        };
        let commit = async {
            tokio::time::timeout(Duration::from_secs(8),async {
                loop {
                    let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted AND $1=ANY(pg_blocking_pids(pid)))")
                        .bind(pid).fetch_one(&mut *admin).await?;
                    if waiting {break;}
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Ok::<_,sqlx::Error>(())
            }).await??;
            sqlx::query("UPDATE user_permissions up SET effect='DENY' FROM permissions p WHERE up.permission_id=p.id AND p.service_id=101").execute(&mut *admin).await?;
            admin.commit().await?;
            anyhow::Ok(())
        };
        let (committed, result) = tokio::join!(commit, request);
        committed?;
        assert_eq!(
            result.unwrap_err().code(),
            Code::PermissionDenied,
            "{operation}"
        );
        sqlx::query("UPDATE user_permissions up SET effect='ALLOW' FROM permissions p WHERE up.permission_id=p.id AND p.service_id=101").execute(&pool).await?;
    }
    let revision: i64 =
        sqlx::query_scalar("SELECT configuration_revision FROM services WHERE id=101")
            .fetch_one(&pool)
            .await?;
    assert_eq!(revision, 2);
    Ok(())
}
