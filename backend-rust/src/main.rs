//! 학교 코어의 실행 진입점. PostgreSQL 연결과 마이그레이션을 마친 뒤 gRPC 서버, 상태 점검, 이벤트 디스패처를 같은 종료 신호로 관리한다.

mod academic_directory;
mod academics;
mod access_admin;
mod account_directory;
mod authentication;
mod chat;
mod communications;
mod workflows;
mod apidoc_history;
mod database;
mod event_execution;
mod gateway_auth;
mod operations;
mod registry_handler;
mod rpc;
mod school_bridge;
mod school_services;
mod security_support;
mod service_ports;
mod telemetry;
mod transport;

use access_admin::AccessAdminHandler;
use anyhow::{Context, Result};
use authentication::AuthenticationHandler;
use database::Database;
use gateway_auth::GatewayAuth;
use registry_handler::RegistryHandler;
use rpc::registry::service_registry_server::ServiceRegistryServer;
use rpc::security::access_administration_server::AccessAdministrationServer;
use rpc::security::authentication_server::AuthenticationServer;
use std::{env, time::Duration};
use tokio_util::sync::CancellationToken;
use tonic_health::{ServingStatus, server::health_reporter};

/// 종료가 시작된 뒤 진행 중인 RPC와 디스패처가 끝날 때까지 기다리는 최대 시간이다.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// 공유 DB 풀과 게이트웨이 인증을 각 업무 RPC에 연결하고 DB 준비 상태를 표준 gRPC Health 서비스로 제공한다.
/// 종료 신호를 받으면 새 호출 수락을 중단하고 진행 중인 RPC와 이벤트 디스패처를 기다린다.
///
/// # Errors
/// 시작에 필요한 설정·DB 연결·포트 바인딩이 실패하거나 종료 유예 시간이 지나면 오류를 반환한다.
#[tokio::main]
async fn main() -> Result<()> {
    // 로컬 .env를 읽는다.
    dotenvy::dotenv().ok();
    telemetry::init();

    let gateway_auth = GatewayAuth::new(
        env::var("SBE_GATEWAY_TOKEN")
            .ok() // 값을 읽을 수 없으면 None
            .as_deref() // Option<String>을 Option<&str>로 빌려 쓴다.
            .context("SBE_GATEWAY_TOKEN에 ASCII 토큰을 설정하세요.")?,
    )?;

    let url = env::var("DATABASE_URL").context("DATABASE_URL이 필요합니다.")?;
    let db = Database::connect(&url).await.map_err(|error| {
        telemetry::log_db_error("database.connect", None, None, &error);
        anyhow::anyhow!("PostgreSQL 초기화 실패")
    })?;

    let addr = env::var("GRPC_ADDR")
        .or_else(|_| env::var("GPRC_ADDR"))
        .unwrap_or_else(|_| "127.0.0.1:50051".into())
        .parse()?;

    // reporter는 상태를 기록하고, health_service는 외부의 상태 조회에 응답한다.
    let (reporter, health_service) = health_reporter();

    reporter
        .set_service_status("", ServingStatus::NotServing)
        .await;

    // 빈 서비스의 이름 ""은 서버 전체 상태를 나타낸다.
    // 첫 DB 점검이 끝나기 전까지는 준비되지 않았다고 보고한다.
    let registry_service = ServiceRegistryServer::with_interceptor(
        RegistryHandler::new(db.clone()),
        gateway_auth.clone(),
    );
    // 로그인과 계정 관리가 같은 해싱 슬롯을 공유해야 두 RPC의 동시 실행량을 함께 제한할 수 있다.
    let hash_slots = authentication::password_hash_slots();
    let authentication_service = AuthenticationServer::with_interceptor(
        AuthenticationHandler::new(db.clone(), hash_slots.clone()),
        gateway_auth.clone(),
    );
    let access_service = AccessAdministrationServer::with_interceptor(
        AccessAdminHandler::new(db.clone()),
        gateway_auth.clone(),
    );
    let school_service =
        rpc::services::school_services_server::SchoolServicesServer::with_interceptor(
            school_services::SchoolServices::new(db.clone()),
            gateway_auth.clone(),
        );
    let academic_service = rpc::academics::academics_server::AcademicsServer::with_interceptor(
        academics::Academics::new(db.clone()),
        gateway_auth.clone(),
    );
    let execution_service =
        rpc::execution::event_execution_server::EventExecutionServer::with_interceptor(
            event_execution::EventExecution::new(db.clone()),
            gateway_auth.clone(),
        );
    let account_directory_service =
        rpc::directory::account_directory_server::AccountDirectoryServer::with_interceptor(
            account_directory::AccountDirectory::new(db.clone(), hash_slots),
            gateway_auth.clone(),
        );
    let academic_directory_service =
        rpc::school::academic_directory_server::AcademicDirectoryServer::with_interceptor(
            academic_directory::AcademicDirectory::new(db.clone()),
            gateway_auth.clone(),
        );
    let operations_service = rpc::ops::operations_server::OperationsServer::with_interceptor(
        operations::Operations::new(db.clone()),
        gateway_auth.clone(),
    );
    let school_bridge_service =
        rpc::bridge::school_bridge_server::SchoolBridgeServer::with_interceptor(
            school_bridge::SchoolBridge::new(db.clone()),
            gateway_auth.clone(),
        );
    let port_service = rpc::ports::service_ports_server::ServicePortsServer::with_interceptor(
        service_ports::PortRegistry::new(db.clone()),
        gateway_auth.clone(),
    );
    let chat_service = rpc::chat::chat_server::ChatServer::with_interceptor(
        chat::ChatHandler::new(db.clone()),
        gateway_auth.clone(),
    );
    let communications_service =
        rpc::communications::communications_server::CommunicationsServer::with_interceptor(
            communications::CommunicationsHandler::new(db.clone()),
            gateway_auth.clone(),
        );
    let workflows_service = rpc::workflows::workflows_server::WorkflowsServer::with_interceptor(
        workflows::Workflows::new(db.clone()),
        gateway_auth.clone(),
    );
    let api_doc_history_service =
        rpc::apidoc_history::api_doc_history_server::ApiDocHistoryServer::with_interceptor(
            apidoc_history::ApiDocHistoryHandler::new(db.clone()),
            gateway_auth.clone(),
        );
    let worker_db = db.clone();

    // 서버가 요청을 받기 전에 운영체제의 종료 신호를 등록한다.
    #[cfg(unix)]
    let (mut sigint, mut sigterm) = {
        use tokio::signal::unix::{SignalKind, signal};

        (
            signal(SignalKind::interrupt()).context("SIGINT 등록 실패")?, // Ctrl + C
            signal(SignalKind::terminate()).context("SIGTERM 등록 실패")?,
        )
    };

    // 이 작업이 끝나면 Tonic이 새 연결을 닫고 진행 중인 RPC를 기다린다.
    let shutdown = async move {
        // macOS/Linux에서는 먼저 도착한 종료 신호의 이름을 남긴다.
        #[cfg(unix)]
        let signal = tokio::select! {
            _ = sigint.recv() => "SIGINT",
            _ = sigterm.recv() => "SIGTERM",
        };

        #[cfg(not(unix))]
        let signal = match tokio::signal::ctrl_c().await {
            Ok(()) => "Ctrl+C",
            Err(error) => {
                tracing::error!(event = "server.signal_error", %error, "종료 신호 수신 실패");
                "listener_error"
            }
        };

        tracing::info!(
            event = "server.shutdown_requested",
            signal,
            "종료 절차 시작"
        );
    };

    // 두 핸들은 같은 상태를 공유한다. 한쪽에서 알리면 다른 쪽의 대기가 풀린다.
    let shutdown_started = CancellationToken::new();
    let notify_shutdown = shutdown_started.clone();

    let shutdown_with_health = async move {
        // 시작할 때 바로 DB를 확인하고, 이후 5초마다 상태를 갱신한다.
        let monitor = async {
            loop {
                let status = if db.is_ready().await {
                    ServingStatus::Serving
                } else {
                    ServingStatus::NotServing
                };

                reporter.set_service_status("", status).await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        };

        let maintenance = async {
            loop {
                if let Err(error) = account_directory::prune_expired(db.pool()).await {
                    telemetry::log_db_error("accounts.expired_cleanup", None, None, &error);
                }
                if let Err(error) = chat::prune_expired(db.pool()).await {
                    telemetry::log_db_error("chat.expired_cleanup", None, None, &error);
                }
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        };

        // DB가 점검 중이거나 5초를 기다리는 중에도 종료 신호를 받을 수 있다.
        // 둘 다 준비됐으면 shutdown을 먼저 처리한다.
        tokio::select! {
            biased;
            _ = shutdown => {}
            _ = monitor => {}
            _ = maintenance => {}
        }

        // 종료 신호를 받았으니, 이 시점부터 대기 시간을 샌다.
        notify_shutdown.cancel();

        // 이 시점에는 monitor가 중단돼서 마지막 상태를 다시 덮어쓸 수 없다.
        reporter
            .set_service_status("", ServingStatus::NotServing)
            .await;
    };

    tracing::info!(event = "server.starting", %addr, "gRPC 서버 시작 시도");

    let server = transport::server(addr)?
        .add_service(health_service)
        .add_service(registry_service)
        .add_service(authentication_service)
        .add_service(access_service)
        .add_service(school_service)
        .add_service(academic_service)
        .add_service(execution_service)
        .add_service(account_directory_service)
        .add_service(academic_directory_service)
        .add_service(operations_service)
        .add_service(school_bridge_service)
        .add_service(port_service)
        .add_service(chat_service)
        .add_service(communications_service)
        .add_service(workflows_service)
        .add_service(api_doc_history_service)
        .serve_with_shutdown(addr, shutdown_with_health);

    // 서버가 종료되거나 바인딩에 실패하면 디스패처도 멈춘다.
    // 커밋되지 않은 작업은 DB에 남아 다음 기동에서 다시 처리할 수 있다.
    let dispatch = event_execution::run(worker_db, shutdown_started.clone());
    let serve = async {
        let result = server.await;
        shutdown_started.cancel();
        result
    };
    let finished = async {
        let (server_result, ()) = tokio::join!(serve, dispatch);
        server_result
    };
    let grace_expired = async {
        shutdown_started.cancelled().await;
        tokio::time::sleep(SHUTDOWN_GRACE).await;
    };

    tokio::select! {
        biased;
        // 서버 종료와 시간 만료가 동시에 준비되면 서버의 실제 결과를 우선한다.
        result = finished => result?,
        _ = grace_expired => {
            // 로그에서 제한 시간을 숫자 필드로 조회할 수 있다.
            let grace_seconds = SHUTDOWN_GRACE.as_secs();
            tracing::error!(
                event = "server.shutdown_timeout",
                grace_seconds,
                "종료 대기 시간 초과"
            );
            anyhow::bail!("gRPC 종료 대기 시간 {grace_seconds}초 경과");
        }
    }

    tracing::info!(event = "server.stopped", "gRPC 서버 정상 종료");
    Ok(())
}
