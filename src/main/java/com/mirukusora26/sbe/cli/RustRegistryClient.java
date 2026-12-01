package com.mirukusora26.sbe.cli;

import com.mirukusora26.sbe.grpc.registry.v1.GetServiceConfigurationRequest;
import com.mirukusora26.sbe.grpc.registry.v1.ServiceRegistryGrpc;
import com.mirukusora26.sbe.grpc.registry.v1.UpdateServiceConfigurationRequest;
import com.mirukusora26.sbe.rpc.RegistryGrpcConfig;
import java.io.IOException;
import io.grpc.Metadata;
import io.grpc.StatusRuntimeException;
import io.grpc.stub.MetadataUtils;

import java.util.concurrent.TimeUnit;

/** 로컬 Rust의 서비스 설정 조회와 기대 리비전을 사용한 수정 과정을 시연한다. */
public class RustRegistryClient {
    /**
     * 서비스 ID로 현재 설정을 조회하고 두 번째 인자가 {@code --update}이면 읽은 리비전으로 수정한다.
     *
     * @param args 첫 번째는 서비스 ID, 선택적인 두 번째 값 --update는 조회 후 수정도 실행
     * @throws InterruptedException 채널이 종료되기를 기다리는 동안 현재 스레드가 중단된 경우
     */
    public static void main(String[] args) throws InterruptedException, IOException {
        int status = run(args);
        if (status != 0) System.exit(status);
    }

    private static int run(String[] args) throws InterruptedException, IOException {
        // 인자 없이 실행하면 0을 보내므로, Rust의 ID 검증 경로를 확인할 수 있다.
        long serviceId = args.length == 0 ? 0L : Long.parseLong(args[0]);

        // 이 Java 프로그램이 게이트웨이임을 증명하는 공유 토큰이다.
        String gatewayToken = System.getenv("SBE_GATEWAY_TOKEN");
        if (gatewayToken == null || gatewayToken.isEmpty()
                || !gatewayToken.chars().allMatch(c -> c >= '!' && c <= '~')) {
            throw new IllegalStateException("SBE_GATEWAY_TOKEN에 공백 없는 ASCII 토큰을 설정하세요.");
        }

        // 조회와 수정 모두 같은 채널을 사용한다.
        var channel = RegistryGrpcConfig.cliChannel();

        try {
            var headers = new Metadata();

            // 게이트웨이 토큰으로 Rust가 Java 서버를 확인한다.
            headers.put(
                    Metadata.Key.of("x-sbe-gateway-token", Metadata.ASCII_STRING_MARSHALLER),
                    gatewayToken
            );

            // 사용자 세션으로 Rust가 이 서비스의 조회/수정 권한을 확인한다.
            // 세션없이 호출하면 Rust가 UNAUTHENTICATED를 반환한다.
            String sessionToken = System.getenv("SBE_SESSION_TOKEN");
            if (sessionToken != null && !sessionToken.isBlank()) {
                headers.put(
                        Metadata.Key.of("authorization", Metadata.ASCII_STRING_MARSHALLER),
                        "Bearer " + sessionToken
                );
            }

            var registry = ServiceRegistryGrpc.newBlockingStub(channel)
                    .withInterceptors(MetadataUtils.newAttachHeadersInterceptor(headers));

            // 현재 설정을 조회한다.
            var req = GetServiceConfigurationRequest.newBuilder()
                    .setServiceId(serviceId)
                    .build();

            // BlockingStub이므로, 이 Java 스레드는 응답이나 오류를 기다린다. (제한 시간은 3초이다.)
            var res = registry
                    .withDeadlineAfter(3, TimeUnit.SECONDS)
                    .getServiceConfiguration(req);

            System.out.println("Setting revision = " + res.getConfigurationRevision());
            System.out.println("Setting value exists = " + res.hasConfigurationJson());

            // 사용자가 --update 를 붙였을 때만 변경 요청도 보낸다.
            if (args.length >= 2 && "--update".equals(args[1])) {
                var update = UpdateServiceConfigurationRequest.newBuilder()
                        .setServiceId(serviceId)
                        // 방금 읽은 값이 4라면 "아직 4일 때만 저장"을 의미한다.
                        .setExpectedRevision(res.getConfigurationRevision())
                        .setConfigurationJson("{\"enabled\":true}")
                        .build();

                // 기존 게이트웨이 인증이 붙은 스텁에 사용자 헤더를 추가한다.
                // 수정 요청에는 조회와 별도로 새 3초 제한을 부여한다.
                var saved = registry
                        .withDeadlineAfter(3, TimeUnit.SECONDS)
                        .updateServiceConfiguration(update);

                System.out.println("저장된 리비전 = " + saved.getConfigurationRevision());
            }
        } catch (StatusRuntimeException e) {
            // 예: UNAUTHENTICATED, PERMISSION_DENIED, ABORTED.
            var status = e.getStatus();
            System.err.println(status.getCode() + " / " + status.getDescription());
            return 1;
        } finally {
            // 성공과 실패 어느 쪽이든 채널을 닫고 종료를 최대 3초 기다린다.
            channel.shutdownNow().awaitTermination(3, TimeUnit.SECONDS);
        }
        return 0;
    }
}
