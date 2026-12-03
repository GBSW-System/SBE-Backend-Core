//! Java 게이트웨이와 공유하는 Protobuf 계약에서 생성한 gRPC 타입.

/// 학생의 학적과 배정 이력을 조회하고 상태를 변경하는 계약.
pub(crate) mod academics {
    tonic::include_proto!("sbe.academics.v1");
}

/// 서브 서비스가 학적 명단을 동기화하고 사용자 위임을 확인하는 계약.
pub(crate) mod bridge {
    tonic::include_proto!("sbe.bridge.v1");
}

/// 인증된 사용자의 채팅방, 메시지, AI 응답을 저장하는 계약.
pub(crate) mod chat {
    tonic::include_proto!("sbe.chat.v1");
}

pub(crate) mod communications {
    tonic::include_proto!("sbe.communications.v1");
}

pub(crate) mod workflows {
    tonic::include_proto!("sbe.workflows.v1");
}

pub(crate) mod apidoc_history {
    tonic::include_proto!("sbe.apidoc.v1");
}

/// 사용자 계정, 개인정보, 환경설정과 접근 권한을 관리하는 계약.
pub(crate) mod directory {
    tonic::include_proto!("sbe.directory.v1");
}

/// 이벤트 구독과 작업의 예약·할당·성공·실패 처리를 위한 계약.
pub(crate) mod execution {
    tonic::include_proto!("sbe.execution.v1");
}

/// 점검, 기능 플래그, 감사, 작업 현황 등 코어 운영 기능의 계약.
pub(crate) mod ops {
    tonic::include_proto!("sbe.ops.v1");
}

/// 실행 중인 서비스 인스턴스의 포트 임대를 보고하고 목록을 조회하는 계약.
pub(crate) mod ports {
    tonic::include_proto!("sbe.ports.v1");
}

/// 서비스 설정의 현재 값, 리비전 이력과 복원을 위한 계약.
pub(crate) mod registry {
    tonic::include_proto!("sbe.registry.v1");
}

/// 학사 조직·기간·학급 명단과 일괄 배정을 다루는 계약.
pub(crate) mod school {
    tonic::include_proto!("sbe.school.v1");
}

/// 사용자 인증과 세션, 역할 및 권한 관리에 쓰는 계약.
pub(crate) mod security {
    tonic::include_proto!("sbe.security.v1");
}

/// 학교 서비스의 등록, 수명 주기와 서비스 계정 관리를 위한 계약.
pub(crate) mod services {
    tonic::include_proto!("sbe.services.v1");
}
