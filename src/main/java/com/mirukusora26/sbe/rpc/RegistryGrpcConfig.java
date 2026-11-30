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

@Configuration
public class RegistryGrpcConfig {

    @Bean(destroyMethod = "shutdown")
    public ManagedChannel registryChannel(
            @Value("${sbe.grpc.host:127.0.0.1}") String host,
            @Value("${sbe.grpc.port:50051}") int port,
            @Value("${sbe.grpc.tls.enabled:false}") boolean requireTls,
            @Value("${sbe.grpc.tls.ca-file:}") String caFile
    ) throws IOException {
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
