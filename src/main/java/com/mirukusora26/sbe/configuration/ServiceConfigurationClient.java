package com.mirukusora26.sbe.configuration;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.grpc.registry.v1.*;
import io.grpc.ManagedChannel;
import org.springframework.stereotype.Service;

/** 서비스 설정의 현재 값과 이력 조회, 수정·복원을 Rust 레지스트리 RPC로 전달한다. */
@Service
public class ServiceConfigurationClient {
    /** 현재 설정 및 이력을 관리하는 Rust 레지스트리의 기본 스텁이다. */
    private final ServiceRegistryGrpc.ServiceRegistryBlockingStub registry;
    /** 호출마다 인증 헤더와 추적 ID를 붙이고 제한 시간을 설정한다. */
    private final GatewayRpc gateway;

    /**
     * 공유 gRPC 채널로 서비스 설정 스텁을 만들고 호출에 필요한 의존성을 연결한다.
     *
     * @param registryChannel Rust gRPC 서버에 연결된 공유 채널
     * @param gateway 인증 헤더·추적 ID·제한 시간을 붙이는 공통 RPC 구성 요소
     */
    public ServiceConfigurationClient(ManagedChannel registryChannel, GatewayRpc gateway) {
        this.registry = ServiceRegistryGrpc.newBlockingStub(registryChannel);
        this.gateway = gateway;
    }

    // 기존 GET 컨트롤러가 호출하는 메서드. 호출 방식은 그대로다.
    /**
     * 읽기 대상 서비스와 호출자 정보를 담아 현재 설정을 조회한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param authorization 호출자가 보낸 Authorization 헤더 값
     * @return 설정 JSON과 현재 리비전
     */
    public GetServiceConfigurationResponse getConfiguration(long serviceId, String authorization) {
        var request = GetServiceConfigurationRequest.newBuilder()
                .setServiceId(serviceId)
                .build();

        return gateway.forSession(registry, authorization).getServiceConfiguration(request);
    }

    // 저장한 리비전에 저장된 설정과 당시 리비전 번호를 반환한다.
    /**
     * 현재 설정과 별도로 지정한 과거 리비전의 값을 조회한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param revision 데이터의 변경 버전
     * @param authorization 호출자가 보낸 Authorization 헤더 값
     * @return 선택한 리비전의 설정 스냅숏
     */
    public GetServiceConfigurationResponse getConfigurationAtRevision(
            long serviceId, long revision, String authorization) {
        var request = GetServiceConfigurationAtRevisionRequest.newBuilder()
                .setServiceId(serviceId)
                .setRevision(revision)
                .build();

        // 기존 조회와 같은 인증 헤더, 요청 ID, 3초 제한을 사용한다.
        return gateway.forSession(registry, authorization).getServiceConfigurationAtRevision(request);

    }

    /**
     * 커서가 있으면 해당 리비전보다 앞선 설정 이력을 요청한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param beforeRevision 이 리비전보다 이전의 기록을 읽기 위한 커서
     * @param authorization 호출자가 보낸 Authorization 헤더 값
     * @return 리비전 목록과 다음 페이지의 커서
     */
    public ListServiceConfigurationRevisionsResponse listConfigurationRevisions(
            long serviceId, Long beforeRevision, String authorization) {
        var request = ListServiceConfigurationRevisionsRequest.newBuilder()
                .setServiceId(serviceId);

        // 첫 페이지에서는 필드를 생략한다, 사용자가 0을 보내면 Rust가 검증한다.
        if (beforeRevision != null) {
            request.setBeforeRevision(beforeRevision);
        }

        return gateway.forSession(registry, authorization).listServiceConfigurationRevisions(request.build());
    }

    /**
     * 과거 설정을 현재 기대 리비전 위에 새 버전으로 복원한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param expectedRevision 호출자가 마지막으로 확인한 리비전
     * @param sourceRevision 현재 설정으로 복원할 과거 리비전
     * @param authorization 호출자가 보낸 Authorization 헤더 값
     * @return 복원으로 생성된 설정 리비전
     */
    public long restoreConfiguration(long serviceId, long expectedRevision,
                                     long sourceRevision, String authorization) {
        var request = RestoreServiceConfigurationRequest.newBuilder()
                .setServiceId(serviceId)
                .setExpectedRevision(expectedRevision)
                .setSourceRevision(sourceRevision)
                .build();

        // Rust가 사용자 세션으로 쓰기 권한과 복원 작업자를 확인한다.
        return gateway.forSession(registry, authorization).restoreServiceConfiguration(request)
                .getConfigurationRevision();
    }

    // PUT 컨트롤러가 호출할 메서드. 저장에 성공하면 새 리비전을 반환한다.
    /**
     * 기대 리비전과 직렬화한 JSON 값을 코어에 보내 설정 변경을 요청한다.
     *
     * @param serviceId 대상 서비스 ID
     * @param expectedRevision 호출자가 마지막으로 확인한 리비전
     * @param configurationJson 저장할 설정을 직렬화한 JSON 문자열
     * @param authorization 호출자가 보낸 Authorization 헤더 값
     * @return 저장 후 발급된 설정 리비전
     */
    public long updateConfiguration(long serviceId, long expectedRevision,
                                    String configurationJson, String authorization) {
        var request = UpdateServiceConfigurationRequest.newBuilder()
                .setServiceId(serviceId)
                .setExpectedRevision(expectedRevision)
                .setConfigurationJson(configurationJson)
                .build();

        return gateway.forSession(registry, authorization)
                .updateServiceConfiguration(request)
                .getConfigurationRevision();
    }
}
