package com.mirukusora26.sbe.rpc;

import com.mirukusora26.sbe.web.RequestIdFilter;
import io.grpc.Metadata;
import io.grpc.Status;
import io.grpc.stub.AbstractStub;
import io.grpc.stub.MetadataUtils;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Component;

import java.util.UUID;
import java.util.concurrent.TimeUnit;

@Component
public class GatewayRpc {
    private static final Metadata.Key<String> GATEWAY_TOKEN =
            Metadata.Key.of("x-sbe-gateway-token", Metadata.ASCII_STRING_MARSHALLER);
    private static final Metadata.Key<String> AUTHORIZATION =
            Metadata.Key.of("authorization", Metadata.ASCII_STRING_MARSHALLER);
    private static final Metadata.Key<String> REQUEST_ID =
            Metadata.Key.of("x-request-id", Metadata.ASCII_STRING_MARSHALLER);

    private final String gatewayToken;

    GatewayRpc(@Value("${SBE_GATEWAY_TOKEN}") String gatewayToken) {
        if (gatewayToken.isEmpty() || !gatewayToken.chars().allMatch(c -> c >= '!' && c <= '~')) {
            throw new IllegalStateException("SBE_GATEWAY_TOKEN에 공백 없는 ASCII 토큰을 설정하세요.");
        }
        this.gatewayToken = gatewayToken;
    }

    // 로그인은 게이트웨이만, 나머지 요청은 게이트웨이와 사용자 세션을 함께 인증한다.
    public <S extends AbstractStub<S>> S forGateway(S stub) {
        return withMetadata(stub, null);
    }

    public <S extends AbstractStub<S>> S forSession(S stub, String authorization) {
        if (authorization == null || !authorization.startsWith("Bearer ")
                || authorization.length() == 7
                || !authorization.substring(7).chars().allMatch(c -> c >= '!' && c <= '~')) {
            throw Status.UNAUTHENTICATED.asRuntimeException();
        }
        return withMetadata(stub, authorization);
    }

    private <S extends AbstractStub<S>> S withMetadata(S stub, String authorization) {
        var headers = new Metadata();
        headers.put(GATEWAY_TOKEN, gatewayToken);
        if (authorization != null) {
            headers.put(AUTHORIZATION, authorization);
        }
        String requestId = RequestIdFilter.currentId();
        headers.put(REQUEST_ID, requestId != null ? requestId : UUID.randomUUID().toString());
        return stub.withInterceptors(MetadataUtils.newAttachHeadersInterceptor(headers))
                .withDeadlineAfter(3, TimeUnit.SECONDS);
    }
}
