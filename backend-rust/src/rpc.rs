//! Java 게이트웨이와 공유하는 Protobuf 계약에서 생성한 gRPC 타입.

pub(crate) mod academics {
    tonic::include_proto!("sbe.academics.v1");
}

pub(crate) mod bridge {
    tonic::include_proto!("sbe.bridge.v1");
}

pub(crate) mod directory {
    tonic::include_proto!("sbe.directory.v1");
}

pub(crate) mod execution {
    tonic::include_proto!("sbe.execution.v1");
}

pub(crate) mod ops {
    tonic::include_proto!("sbe.ops.v1");
}

pub(crate) mod ports {
    tonic::include_proto!("sbe.ports.v1");
}

pub(crate) mod registry {
    tonic::include_proto!("sbe.registry.v1");
}

pub(crate) mod school {
    tonic::include_proto!("sbe.school.v1");
}

pub(crate) mod security {
    tonic::include_proto!("sbe.security.v1");
}

pub(crate) mod services {
    tonic::include_proto!("sbe.services.v1");
}
