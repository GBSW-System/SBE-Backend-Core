package com.mirukusora26.sbe.configuration;

import com.mirukusora26.sbe.rpc.GatewayRpc;
import com.mirukusora26.sbe.grpc.registry.v1.*;
import io.grpc.ManagedChannel;
import org.springframework.stereotype.Service;

@Service
public class ServiceConfigurationClient {
    private final ServiceRegistryGrpc.ServiceRegistryBlockingStub registry;
    private final GatewayRpc gateway;

    public ServiceConfigurationClient(ManagedChannel registryChannel, GatewayRpc gateway) {
        this.registry = ServiceRegistryGrpc.newBlockingStub(registryChannel);
        this.gateway = gateway;
    }

    // 기존 GET 컨트롤러가 호출하는 메서드. 호출 방식은 그대로다.
    public GetServiceConfigurationResponse getConfiguration(long serviceId, String authorization) {
        var request = GetServiceConfigurationRequest.newBuilder()
                .setServiceId(serviceId)
                .build();

        return gateway.forSession(registry, authorization).getServiceConfiguration(request);
    }

    // 저장한 리비전에 저장된 설정과 당시 리비전 번호를 반환한다.
    public GetServiceConfigurationResponse getConfigurationAtRevision(
            long serviceId, long revision, String authorization) {
        var request = GetServiceConfigurationAtRevisionRequest.newBuilder()
                .setServiceId(serviceId)
                .setRevision(revision)
                .build();

        // 기존 조회와 같은 인증 헤더, 요청 ID, 3초 제한을 사용한다.
        return gateway.forSession(registry, authorization).getServiceConfigurationAtRevision(request);

    }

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
