use super::*;
use sqlx::PgPool;
use tonic::Code;
use tonic::transport::server::TcpConnectInfo;

fn request<T>(body: T, token: &str) -> Request<T> {
    let mut request = Request::new(body);
    request
        .metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    request.extensions_mut().insert(TcpConnectInfo {
        local_addr: Some("127.0.0.1:51771".parse().unwrap()),
        remote_addr: None,
    });
    request
}

fn port(protocol: &str, port: i32) -> ServicePort {
    ServicePort {
        protocol: protocol.into(),
        port,
    }
}

fn report(instance: &str, ports: Vec<ServicePort>, token: &str) -> Request<ReportPortsRequest> {
    request(
        ReportPortsRequest {
            instance_id: instance.into(),
            ports,
        },
        token,
    )
}

fn list(service_caller: bool, after_id: Option<i64>, token: &str) -> Request<ListPortsRequest> {
    request(
        ListPortsRequest {
            service_caller,
            after_id,
        },
        token,
    )
}

async fn setup(pool: &PgPool) -> anyhow::Result<PortRegistry> {
    sqlx::raw_sql(include_str!("../operations/fixtures/ops.sql"))
        .execute(pool)
        .await?;
    sqlx::raw_sql(
        "INSERT INTO service_accounts(id,service_id,client_id,name,status,token_hash)
         VALUES(96,91,'another-server','Replica','ACTIVE',sha256('report-two'::bytea));
         INSERT INTO service_account_permissions(service_account_id,permission_id)
         SELECT a.id,p.id FROM service_accounts a CROSS JOIN permissions p
         WHERE (a.id IN (91,96) AND p.code='service-account.ports.report')
            OR (a.id=92 AND p.code='service-account.ports.read');",
    )
    .execute(pool)
    .await?;
    Ok(PortRegistry::new(Database::from_pool(pool.clone())))
}

#[sqlx::test(migrations = "./migrations")]
async fn permissions_and_current_core_ports(pool: PgPool) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    let admin = api
        .list_ports(list(false, None, "ops-test"))
        .await?
        .into_inner();
    assert_eq!(
        admin.core_ports,
        vec![
            port("grpc", 51771),
            port("postgresql", pool.connect_options().get_port().into())
        ]
    );
    assert!(admin.instances.is_empty());
    assert_eq!(
        api.list_ports(list(true, None, "ops-sub"))
            .await?
            .into_inner(),
        admin
    );
    assert_eq!(
        api.list_ports(list(true, None, "ops-base"))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        api.list_ports(list(false, None, "auditor-test"))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        api.list_ports(list(false, None, "ops-sub"))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    assert_eq!(
        api.list_ports(list(true, None, "ops-test"))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    assert_eq!(
        api.report_ports(report("one", vec![port("http", 8091)], "ops-sub"))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        api.report_ports(report("one", vec![], "not-issued"))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn replace_withdraw_and_enforce_owner_under_race(pool: PgPool) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    let a = api.report_ports(report("instance-1", vec![port("https", 8443)], "ops-base"));
    let b = api.report_ports(report("instance-1", vec![port("http", 8091)], "report-two"));
    let (a, b) = tokio::join!(a, b);
    let (owner, other) = match (a, b) {
        (Ok(_), Err(e)) if e.code() == Code::AlreadyExists => ("ops-base", "report-two"),
        (Err(e), Ok(_)) if e.code() == Code::AlreadyExists => ("report-two", "ops-base"),
        pair => panic!("예상하지 못한 소유권 결과: {pair:?}"),
    };
    let ports = vec![port("http", 8092), port("grpc", 60000)];
    for _ in 0..2 {
        let expires = api
            .report_ports(report("instance-1", ports.clone(), owner))
            .await?
            .into_inner()
            .expires_at;
        assert!(
            (chrono::Utc::now().timestamp() + 87..=chrono::Utc::now().timestamp() + 91)
                .contains(&expires)
        );
    }
    assert_eq!(
        api.report_ports(report("instance-1", vec![], other))
            .await
            .unwrap_err()
            .code(),
        Code::AlreadyExists
    );
    let page = api
        .list_ports(list(true, None, "ops-sub"))
        .await?
        .into_inner();
    assert_eq!(page.instances.len(), 1);
    assert_eq!(page.instances[0].service_code, "ops-base");
    assert_eq!(
        page.instances[0].ports,
        vec![port("grpc", 60000), port("http", 8092)]
    );
    for malformed in [
        report("bad/id", ports.clone(), owner),
        report("instance-1", vec![port("http", 0)], owner),
        report("instance-1", vec![port("http", 65536)], owner),
        report("instance-1", vec![port("ssh", 22)], owner),
        report(
            "instance-1",
            vec![port("http", 8090), port("http", 8090)],
            owner,
        ),
    ] {
        assert_eq!(
            api.report_ports(malformed).await.unwrap_err().code(),
            Code::InvalidArgument
        );
    }
    assert_eq!(
        api.list_ports(list(true, None, "ops-sub"))
            .await?
            .into_inner(),
        page
    );
    for _ in 0..2 {
        assert_eq!(
            api.report_ports(report("instance-1", vec![], owner))
                .await?
                .into_inner()
                .expires_at,
            0
        );
    }
    assert!(
        api.list_ports(list(true, None, "ops-sub"))
            .await?
            .into_inner()
            .instances
            .is_empty()
    );
    api.report_ports(report("instance-1", vec![port("http", 8000)], other))
        .await?;
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn hide_expired_inactive_and_revoked_leases(pool: PgPool) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    let send = || api.report_ports(report("slbe-1", vec![port("http", 8091)], "ops-base"));
    let read = || api.list_ports(list(true, None, "ops-sub"));
    send().await?;
    sqlx::query("UPDATE service_port_leases SET expires_at=statement_timestamp()")
        .execute(&pool)
        .await?;
    assert!(read().await?.into_inner().instances.is_empty());
    api.report_ports(report("slbe-1", vec![port("https", 443)], "report-two"))
        .await?;
    sqlx::query(
        "UPDATE services SET status='INACTIVE',lifecycle_revision=lifecycle_revision+1 WHERE id=91",
    )
    .execute(&pool)
    .await?;
    assert!(read().await?.into_inner().instances.is_empty());
    sqlx::query(
        "UPDATE services SET status='ACTIVE',lifecycle_revision=lifecycle_revision+1 WHERE id=91",
    )
    .execute(&pool)
    .await?;
    assert!(read().await?.into_inner().instances.is_empty());
    api.report_ports(report("slbe-1", vec![port("https", 443)], "report-two"))
        .await?;
    sqlx::query(
        "UPDATE service_accounts SET credential_revision=credential_revision+1 WHERE id=96",
    )
    .execute(&pool)
    .await?;
    assert!(read().await?.into_inner().instances.is_empty());
    api.report_ports(report("slbe-1", vec![port("https", 443)], "report-two"))
        .await?;
    sqlx::query("DELETE FROM service_account_permissions g USING permissions p WHERE g.permission_id=p.id AND p.code='service-account.ports.report' AND g.service_account_id=96").execute(&pool).await?;
    assert!(read().await?.into_inner().instances.is_empty());
    api.report_ports(report("slbe-2", vec![port("http", 8091)], "ops-base"))
        .await?;
    sqlx::query("UPDATE service_accounts SET status='REVOKED' WHERE id=91")
        .execute(&pool)
        .await?;
    assert!(read().await?.into_inner().instances.is_empty());
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn pagination_preserves_order_on_renewal(pool: PgPool) -> anyhow::Result<()> {
    let api = setup(&pool).await?;
    for n in 0..=PAGE_SIZE {
        api.report_ports(report(
            &format!("instance-{n}"),
            vec![port("http", 8091)],
            "ops-base",
        ))
        .await?;
    }
    let first = api
        .list_ports(list(true, None, "ops-sub"))
        .await?
        .into_inner();
    assert_eq!(first.instances.len(), PAGE_SIZE);
    api.report_ports(report("instance-0", vec![port("http", 8092)], "ops-base"))
        .await?;
    let second = api
        .list_ports(list(true, Some(first.next_after_id.unwrap()), "ops-sub"))
        .await?
        .into_inner();
    assert_eq!(second.instances.len(), 1);
    assert_eq!(
        second.instances[0].instance_id,
        format!("instance-{PAGE_SIZE}")
    );
    assert!(second.next_after_id.is_none());
    assert_eq!(
        api.list_ports(list(true, Some(-2), "ops-sub"))
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    Ok(())
}
