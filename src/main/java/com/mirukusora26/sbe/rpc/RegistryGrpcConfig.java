package com.mirukusora26.sbe.rpc;

import io.grpc.Grpc;
import io.grpc.InsecureChannelCredentials;
import io.grpc.ManagedChannel;
import io.grpc.TlsChannelCredentials;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;

import java.io.File;
import java.io.IOException;
import java.net.InetAddress;

/** Rust 코어 연결에 사용할 공유 gRPC 채널과 TLS 신뢰 설정을 구성한다. */
@Configuration
public class RegistryGrpcConfig {

    /**
     * 명시적인 로컬 평문 연결과 원격 TLS 연결을 구분해 Spring이 종료 시 닫을 채널을 만든다.
     *
     * @param host Rust 서버의 호스트 이름 또는 IP 주소
     * @param port Rust gRPC 서버의 TCP 포트
     * @param requireTls 루프백에서도 TLS를 요구할지 여부
     * @param caFile 선택적으로 신뢰할 CA 인증서 경로
     * @return 설정된 호스트와 포트로 연결하는 gRPC 채널
     * @throws IOException CA 인증서 파일을 읽을 수 없는 경우
     */
    @Bean(destroyMethod = "shutdown")
    public ManagedChannel registryChannel(
            @Value("${sbe.grpc.host:127.0.0.1}") String host,
            @Value("${sbe.grpc.port:50051}") int port,
            @Value("${sbe.grpc.tls.enabled:true}") boolean requireTls,
            @Value("${sbe.grpc.tls.ca-file:}") String caFile
    ) throws IOException {
        return channel(host, port, requireTls, caFile);
    }

    /** CLI도 게이트웨이와 같은 호스트 검증과 신뢰 저장소를 사용한다. */
    public static ManagedChannel cliChannel() throws IOException {
        var env = System.getenv();
        return channel(env.getOrDefault("SBE_GRPC_HOST", "127.0.0.1"),
                Integer.parseInt(env.getOrDefault("SBE_GRPC_PORT", "50051")),
                true,
                env.getOrDefault("SBE_GRPC_TLS_CA_FILE", ""));
    }

    private static ManagedChannel channel(String host, int port, boolean requireTls, String caFile) throws IOException {
        String loopback = plaintextLoopback(host, requireTls, caFile);
        if (loopback != null) {
            return Grpc.newChannelBuilderForAddress(loopback, port,
                    InsecureChannelCredentials.create()).build();
        }

        // 원격 주소에는 서버 인증서와 호스트명을 검증하는 TLS 채널을 사용한다.
        var tls = TlsChannelCredentials.newBuilder();
        if (!caFile.isBlank()) {
            tls.trustManager(new File(caFile));
        }
        return Grpc.newChannelBuilderForAddress(host, port, tls.build()).build();
    }

    // 이 분기는 DNS를 조회하지 않는다. 평문 연결은 실제 루프백 IP에 고정한다.
    /**
     * DNS 조회 없이 로컬 루프백 리터럴과 localhost만 평문 연결 대상으로 인정한다.
     *
     * @param host Rust 서버의 호스트 이름 또는 IP 주소
     * @param requireTls 루프백에서도 TLS를 요구할지 여부
     * @param caFile 선택적으로 신뢰할 CA 인증서 경로
     * @return 평문 연결이 가능하면 루프백 IP, TLS를 사용해야 하면 null
     */
    static String plaintextLoopback(String host, boolean requireTls, String caFile) {
        if (requireTls || !caFile.isBlank()) {
            return null;
        }
        if ("localhost".equalsIgnoreCase(host)) {
            return "127.0.0.1";
        }
        try {
            InetAddress address = InetAddress.ofLiteral(host);
            return address.isLoopbackAddress() ? address.getHostAddress() : null;
        } catch (IllegalArgumentException hostname) {
            return null;
        }
    }
}
