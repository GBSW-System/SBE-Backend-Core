package com.mirukusora26.sbe.registry;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.google.protobuf.Empty;
import com.mirukusora26.sbe.grpc.services.v1.*;
import io.grpc.ManagedChannel;
import org.springframework.stereotype.Service;

/** 학교 서비스 등록·활성화, 계정 발급·폐기와 서비스 자체 설정 조회를 Rust에 요청한다. */
@Service
class SchoolServiceClient {
    /** Rust의 해당 도메인 RPC를 호출할 기본 블로킹 스텁이다. */
    private final SchoolServicesGrpc.SchoolServicesBlockingStub stub;
    /** 호출마다 인증 헤더와 추적 ID를 붙이고 제한 시간을 설정한다. */
    private final GatewayRpc gateway;

    /**
     * 공유 gRPC 채널로 서비스 등록 스텁을 만들고 호출에 필요한 의존성을 연결한다.
     *
     * @param channel Rust gRPC 서버에 연결된 공유 채널
     * @param gateway 인증 헤더·추적 ID·제한 시간을 붙이는 공통 RPC 구성 요소
     */
    SchoolServiceClient(ManagedChannel channel, GatewayRpc gateway) {
        this.stub = SchoolServicesGrpc.newBlockingStub(channel);
        this.gateway = gateway;
    }

    /**
     * 의존 서비스 정보를 포함한 등록 요청을 코어로 보낸다.
     *
     * @param request 코어에 전달할 서비스 등록 요청
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 등록된 학교 서비스 정보
     */
    ServiceInfo register(RegisterServiceRequest request, String bearer) {
        return gateway.forSession(stub, bearer).registerService(request);
    }

    /**
     * 등록 ID에 해당하는 학교 서비스의 메타데이터를 읽는다.
     *
     * @param id 학교 서비스 레지스트리의 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 서비스 기본 정보와 상태
     */
    ServiceInfo get(long id, String bearer) {
        return gateway.forSession(stub, bearer).getService(ServiceId.newBuilder().setId(id).build());
    }

    /**
     * 기대 리비전과 활성화 여부를 코어에 전달해 수명주기 상태를 변경한다.
     *
     * @param request 코어에 전달할 서비스 상태 변경 요청
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 상태 전환 후 서비스 정보
     */
    ServiceInfo status(SetServiceStatusRequest request, String bearer) {
        return gateway.forSession(stub, bearer).setServiceStatus(request);
    }

    /**
     * 소유 서비스와 scope가 포함된 계정 발급 요청을 보낸다.
     *
     * @param request 코어에 전달할 서비스 계정 발급 요청
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 서비스 계정 ID와 새 자격 증명
     */
    IssuedServiceAccount issue(IssueServiceAccountRequest request, String bearer) {
        return gateway.forSession(stub, bearer).issueServiceAccount(request);
    }

    /**
     * 대상 서비스가 소유한 계정의 자격 증명을 폐기한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param accountId 서비스 계정 ID
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     */
    void revoke(long serviceId, long accountId, String bearer) {
        var request = RevokeServiceAccountRequest.newBuilder().setServiceId(serviceId).setAccountId(accountId).build();
        gateway.forSession(stub, bearer).revokeServiceAccount(request);
    }

    /**
     * 서비스 계정 자격 증명에서 소유 서비스를 식별해 자체 설정을 가져온다.
     *
     * @param bearer 호출자가 보낸 Authorization 헤더 값
     * @return 호출 서비스의 설정과 리비전
     */
    OwnConfiguration ownConfiguration(String bearer) {
        return gateway.forSession(stub, bearer).getOwnConfiguration(Empty.getDefaultInstance());
    }
}
