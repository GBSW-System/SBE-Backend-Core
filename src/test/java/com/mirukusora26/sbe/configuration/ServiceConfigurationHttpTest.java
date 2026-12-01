package com.mirukusora26.sbe.configuration;

import org.junit.jupiter.api.Test;
import org.springframework.boot.test.context.SpringBootTest;
import org.springframework.boot.test.web.server.LocalServerPort;
import tools.jackson.databind.json.JsonMapper;

import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.time.Duration;
import java.util.List;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;

// 실제 서버를 빈 포트에 띄워 서블릿의 오류 처리와 보안 필터까지 거친다.
/** 실제 서블릿 서버로 설정 API를 호출해 경로 접두사, 요청 식별자, 입력 오류 처리를 검증한다. */
@SpringBootTest(webEnvironment = SpringBootTest.WebEnvironment.RANDOM_PORT,
        properties = {"SBE_GATEWAY_TOKEN=test-gateway", "SBE_DOCS_LAN_IP="})
class ServiceConfigurationHttpTest {

    /** 실제 HTTP 요청을 보내기 위해 테스트 서버가 배정받은 포트를 보관한다. */
    @LocalServerPort
    private int port;

    /**
     * 실제 복원 URL에 인증 헤더가 없을 때 401을 반환하고 응답 본문과 헤더의 요청 ID가 같은지 확인한다.
     *
     * @throws Exception 실제 서버와의 HTTP 통신 또는 JSON 응답 확인 중 예외가 발생한 경우
     */
    @Test
    void restoreWithoutBearerReturns401OverHttp() throws Exception {
        // 실제 보안 필터를 지나 Java gRPC 클라이언트의 세션 검증까지 도달한다.
        var request = HttpRequest.newBuilder(
                        URI.create("http://127.0.0.1:" + port + "/api/sbe/services/7/configuration/revisions/1/restore"))
                .timeout(Duration.ofSeconds(5))
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString("{\"expectedRevision\":2}"))
                .build();

        try (var http = HttpClient.newHttpClient()) {
            var response = http.send(request, HttpResponse.BodyHandlers.ofString());
            assertEquals(401, response.statusCode());
            var body = JsonMapper.shared().readTree(response.body());
            assertEquals("AUTHENTICATION_REQUIRED", body.get("code").asString());
            assertEquals(response.headers().firstValue("X-Request-Id").orElseThrow(),
                    body.get("requestId").asString());
        }
    }

    /**
     * 코어 접두사 /api/sbe가 없는 이전 설정 경로가 실제 HTTP 서버에서 404를 반환하는지 확인한다.
     *
     * @throws Exception 실제 서버와의 HTTP 통신 또는 JSON 응답 확인 중 예외가 발생한 경우
     */
    @Test
    void routeOutsideCoreNamespaceIsNotServed() throws Exception {
        var request = HttpRequest.newBuilder(URI.create("http://127.0.0.1:" + port + "/services/7/configuration"))
                .timeout(Duration.ofSeconds(5))
                .GET()
                .build();
        try (var http = HttpClient.newHttpClient()) {
            assertEquals(404, http.send(request, HttpResponse.BodyHandlers.discarding()).statusCode());
        }
    }

    /**
     * 잘린 JSON을 두 번 보내 각각 400을 받고, 클라이언트가 보낸 ID 대신 서로 다른 요청 ID를 받는지 확인한다.
     *
     * @throws Exception 실제 서버와의 HTTP 통신 또는 JSON 응답 확인 중 예외가 발생한 경우
     */
    @Test
    void malformedJsonReturns400OverHttp() throws Exception {
        // configuration의 값이 오기 전에 본문이 끊긴 상황을 재현한다.
        String brokenJson = "{\"expectedRevision\":3,\"configuration\":";

        // 같은 외부 ID를 두 번 보내도 서버가 각 요청에 고유한 ID를 발급해야한다.
        String callerId = "123e4567-e89b-42d3-a456-426614174000";

        var request = HttpRequest.newBuilder(
                        URI.create("http://127.0.0.1:" + port + "/api/sbe/services/7/configuration"))
                .timeout(Duration.ofSeconds(5))
                .header("Authorization", "Bearer test-session")
                .header("Content-Type", "application/json")
                .header("X-Request-Id", callerId)
                .header("Accept", "application/json")
                .PUT(HttpRequest.BodyPublishers.ofString(brokenJson))
                .build();

        try (var http = HttpClient.newHttpClient()) {
            var first = http.send(request, HttpResponse.BodyHandlers.discarding());
            var second = http.send(request, HttpResponse.BodyHandlers.discarding());

            // 두 요청 모두 JSON 문법 오류이지만, 응답 헤더에서 추적 ID를 얻을 수 있다.
            assertEquals(400, first.statusCode());
            assertEquals(400, second.statusCode());

            String firstId = first.headers().firstValue("X-Request-Id").orElseThrow();
            String secondId = second.headers().firstValue("X-Request-Id").orElseThrow();
            assertNotEquals(firstId, secondId);

            for (String id : List.of(firstId, secondId)) {
                UUID uuid = UUID.fromString(id);
                assertEquals(uuid.toString(), id);
                assertEquals(4, uuid.version());
                assertEquals(2, uuid.variant());
                assertNotEquals(callerId, id);
            }
        }
    }
}
