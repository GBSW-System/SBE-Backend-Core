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

/** Java에서 Rust로 보내는 gRPC 호출마다 게이트웨이 인증과 추적 ID, 제한 시간을 적용한다. */
@Component
public class GatewayRpc {
    /** Rust가 게이트웨이를 식별하는 gRPC 메타데이터 키다. */
    private static final Metadata.Key<String> GATEWAY_TOKEN =
            Metadata.Key.of("x-sbe-gateway-token", Metadata.ASCII_STRING_MARSHALLER);
    /** 사용자 세션 또는 서비스 토큰을 전송할 gRPC 메타데이터 키다. */
    private static final Metadata.Key<String> AUTHORIZATION =
            Metadata.Key.of("authorization", Metadata.ASCII_STRING_MARSHALLER);
    private static final Metadata.Key<String> SERVICE_TOKEN =
            Metadata.Key.of("x-sbe-service-token", Metadata.ASCII_STRING_MARSHALLER);
    private static final Metadata.Key<String> DELEGATION_SCOPE =
            Metadata.Key.of("x-sbe-delegation-scope", Metadata.ASCII_STRING_MARSHALLER);
    /** REST와 Rust 요청을 같은 ID로 추적하는 gRPC 메타데이터 키다. */
    private static final Metadata.Key<String> REQUEST_ID =
            Metadata.Key.of("x-request-id", Metadata.ASCII_STRING_MARSHALLER);

    /** Rust가 Java 게이트웨이를 인증할 때 검사하는 공유 토큰이다. */
    private final String gatewayToken;

    /**
     * 코어에 보낼 공유 토큰이 유효한 인쇄 가능 ASCII 문자열인지 확인한다.
     *
     * @param gatewayToken 게이트웨이가 Rust 코어에 제시할 공유 토큰
     */
    GatewayRpc(@Value("${SBE_GATEWAY_TOKEN}") String gatewayToken) {
        if (gatewayToken.isEmpty() || !gatewayToken.chars().allMatch(c -> c >= '!' && c <= '~')) {
            throw new IllegalStateException("SBE_GATEWAY_TOKEN에 공백 없는 ASCII 토큰을 설정하세요.");
        }
        this.gatewayToken = gatewayToken;
    }

    // 로그인은 게이트웨이만, 나머지 요청은 게이트웨이와 사용자 세션을 함께 인증한다.
    /**
     * 로그인 등 사용자 자격 증명이 없는 호출에 게이트웨이 인증과 추적 정보를 붙인다.
     *
     * @param <S> 원래 메서드를 그대로 호출할 수 있는 gRPC 스텁 타입
     * @param stub 호출할 도메인의 기본 gRPC 스텁
     * @return 이번 호출에 사용할 인증된 스텁
     */
    public <S extends AbstractStub<S>> S forGateway(S stub) {
        return withMetadata(stub, null, null, null);
    }

    /**
     * Bearer 헤더의 형식을 검사한 뒤 게이트웨이 인증과 함께 전달한다.
     *
     * @param <S> 원래 메서드를 그대로 호출할 수 있는 gRPC 스텁 타입
     * @param stub 호출할 도메인의 기본 gRPC 스텁
     * @param authorization 호출자가 보낸 Authorization 헤더 값
     * @return 호출자 자격 증명과 3초 제한 시간이 붙은 스텁
     */
    public <S extends AbstractStub<S>> S forSession(S stub, String authorization) {
        requireBearer(authorization);
        return withMetadata(stub, authorization, null, null);
    }

    /** 사용자 세션과 서브 백엔드 서비스 토큰을 서로 다른 메타데이터로 코어에 전달한다. */
    public <S extends AbstractStub<S>> S forServiceUser(S stub, String authorization, String serviceToken) {
        requireBearer(authorization);
        return withMetadata(stub, authorization, serviceToken, null);
    }

    /** 위임 토큰과 위임 범위를 서비스 자격 증명과 함께 전달한다. */
    public <S extends AbstractStub<S>> S forDelegatedService(
            S stub, String authorization, String serviceToken, String scope) {
        requireBearer(authorization);
        return withMetadata(stub, authorization, serviceToken, scope);
    }

    private static void requireBearer(String authorization) {
        if (authorization == null || !authorization.startsWith("Bearer ")
                || authorization.length() == 7
                || !authorization.substring(7).chars().allMatch(c -> c >= '!' && c <= '~')) {
            throw Status.UNAUTHENTICATED.asRuntimeException();
        }
    }

    /**
     * 매 호출 전용 메타데이터를 만들고 HTTP 요청 ID가 없을 때는 새 UUID를 발급한다.
     *
     * @param <S> 원래 메서드를 그대로 호출할 수 있는 gRPC 스텁 타입
     * @param stub 호출할 도메인의 기본 gRPC 스텁
     * @param authorization 호출자가 보낸 Authorization 헤더 값
     * @param serviceToken 사용자 대신 쓰기를 요청한 서비스의 토큰
     * @param scope 서비스가 요청한 사용자 위임 범위
     * @return 헤더 인터셉터와 3초 제한 시간이 적용된 스텁
     */
    private <S extends AbstractStub<S>> S withMetadata(S stub, String authorization, String serviceToken, String scope) {
        var headers = new Metadata();
        headers.put(GATEWAY_TOKEN, gatewayToken);
        if (authorization != null) {
            headers.put(AUTHORIZATION, authorization);
        }
        if (serviceToken != null) {
            headers.put(SERVICE_TOKEN, serviceToken);
        }
        if (scope != null) {
            headers.put(DELEGATION_SCOPE, scope);
        }
        String requestId = RequestIdFilter.currentId();
        headers.put(REQUEST_ID, requestId != null ? requestId : UUID.randomUUID().toString());
        return stub.withInterceptors(MetadataUtils.newAttachHeadersInterceptor(headers))
                .withDeadlineAfter(3, TimeUnit.SECONDS);
    }
}
