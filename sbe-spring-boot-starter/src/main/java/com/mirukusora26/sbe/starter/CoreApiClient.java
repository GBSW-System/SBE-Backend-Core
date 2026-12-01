package com.mirukusora26.sbe.starter;

import jakarta.annotation.PreDestroy;
import java.net.InetAddress;
import java.net.URI;
import java.net.http.HttpClient;
import java.time.Duration;
import org.springframework.http.client.JdkClientHttpRequestFactory;
import org.springframework.web.client.RestClient;

/** 코어의 서비스 계정 API 호출에 사용할 주소, 인증 헤더와 통신 제한 시간을 관리한다. */
final class CoreApiClient {
    private static final Duration CHAT_TURN_READ_TIMEOUT = Duration.ofSeconds(40);
    /** 애플리케이션 종료 시 함께 닫는 JDK HTTP 클라이언트다. 인증 헤더가 다른 서버로 넘어가지 않도록 리다이렉트를 따르지 않는다. */
    private final HttpClient transport;
    /** 코어 API 기본 주소와 서비스 인증 헤더, 연결·응답 제한 시간이 설정된 전용 REST 클라이언트다. */
    private final RestClient http;
    private final RestClient chatTurns;

    /**
     * 코어 주소와 토큰 형식을 검증하고 연결 및 응답 제한 시간을 적용한다.
     *
     * @param builder 전용 클라이언트를 만들 때 복제할 스프링 빌더
     * @param baseUrl 코어의 기본 주소
     * @param token 이 서비스를 인증할 서비스 계정 토큰
     * @param connectTimeout 코어와 연결할 때 기다리는 최대 시간
     * @param readTimeout 코어 응답을 기다리는 최대 시간
     * @throws IllegalArgumentException 코어 주소나 토큰 형식이 유효하지 않은 경우
     */
    CoreApiClient(RestClient.Builder builder, String baseUrl, String token, Duration connectTimeout, Duration readTimeout, boolean allowLoopbackHttp) {
        URI base = validateBase(baseUrl, allowLoopbackHttp);
        if (token.isEmpty() || !token.chars().allMatch(c -> c >= 33 && c <= 126)) {
            throw new IllegalArgumentException("SBE_SERVICE_TOKEN에는 서비스 계정 토큰을 입력하세요.");
        }
        // 리다이렉트 대상에 서비스 계정의 인증 헤더가 전송되지 않도록 자동 이동을 막는다.
        transport = HttpClient.newBuilder().connectTimeout(connectTimeout)
                .followRedirects(HttpClient.Redirect.NEVER).build();
        // 서비스 계정 헤더는 이 코어 전용 클라이언트에만 적용한다.
        var authenticated = builder.clone().baseUrl(base.toString()).defaultHeaders(h -> h.setBearerAuth(token));
        http = authenticated.clone().requestFactory(requestFactory(readTimeout)).build();
        chatTurns = authenticated.requestFactory(requestFactory(CHAT_TURN_READ_TIMEOUT)).build();
    }

    private JdkClientHttpRequestFactory requestFactory(Duration readTimeout) {
        var factory = new JdkClientHttpRequestFactory(transport);
        factory.setReadTimeout(readTimeout);
        return factory;
    }

    /**
     * 다른 스타터 구성 요소가 코어의 서비스 계정 경로를 호출할 수 있게 한다.
     *
     * @return 코어 주소와 서비스 인증 헤더가 설정된 클라이언트
     */
    RestClient http() {
        return http;
    }

    /** 외부 제공자의 응답을 기다리는 AI 생성 요청에 긴 응답 제한을 적용한다. */
    RestClient chatTurns() {
        return chatTurns;
    }

    /**
     * 코어 주소와 통신 방식을 검사하고 API 경로 접두사를 한 번만 붙인다.
     *
     * @param value 설정에서 읽은 코어 주소
     * @return 코어 서비스를 호출할 API 기본 URI
     * @throws IllegalArgumentException 주소 형식, 구성 요소, 포트 또는 통신 방식이 허용 범위를 벗어난 경우
     */
    private static URI validateBase(String value, boolean allowLoopbackHttp) {
        URI base;
        try {
            base = URI.create(value);
        } catch (IllegalArgumentException e) {
            throw new IllegalArgumentException("SBE_API_URL 형식을 확인하세요.");
        }
        // 경로 접두사는 허용하고 사용자 정보, 쿼리, 프래그먼트가 들어간 주소는 거부한다.
        String host = base.getHost();
        if (host == null || base.getRawUserInfo() != null || base.getRawQuery() != null
                || base.getRawFragment() != null || base.getPort() == 0 || base.getPort() > 65535
                || !("https".equalsIgnoreCase(base.getScheme())
                || ("http".equalsIgnoreCase(base.getScheme()) && allowLoopbackHttp && isLoopback(host)))) {
            throw new IllegalArgumentException("SBE_API_URL은 HTTPS 또는 로컬 루프백 HTTP 주소여야 합니다.");
        }
        // 리버스 프록시의 앞 경로는 유지하고 이미 붙어 있는 코어 접두사는 한 번만 사용한다.
        String path = base.getRawPath().replaceFirst("/+$", "");
        String prefix = path.endsWith("/api/sbe") ? path : path + "/api/sbe";
        return URI.create(base.getScheme() + "://" + base.getRawAuthority() + prefix);
    }

    /**
     * DNS 조회 없이 호스트가 localhost 또는 루프백 IP 리터럴인지 확인한다.
     *
     * @param host URI에서 읽은 호스트
     * @return 같은 컴퓨터로 연결되는 루프백 주소이면 true
     */
    private static boolean isLoopback(String host) {
        if ("localhost".equalsIgnoreCase(host)) {
            return false;
        }
        try {
            return InetAddress.ofLiteral(host).isLoopbackAddress();
        } catch (IllegalArgumentException e) {
            return false;
        }
    }

    /** 애플리케이션 종료 시 코어 요청을 처리하던 HTTP 전송 자원을 정리한다. */
    @PreDestroy
    void stop() {
        transport.shutdownNow();
    }
}
