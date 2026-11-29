package com.mirukusora26.sbe;

import org.junit.jupiter.api.Test;
import org.springframework.boot.test.context.SpringBootTest;
import org.springframework.boot.test.web.server.LocalServerPort;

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
@SpringBootTest(webEnvironment = SpringBootTest.WebEnvironment.RANDOM_PORT)
class ServiceConfigurationHttpTest {

    @LocalServerPort
    private int port;

    @Test
    void malformedJsonReturns400OverHttp() throws Exception {
        // configuration의 값이 오기 전에 본문이 끊긴 상황을 재현한다.
        String brokenJson = "{\"expectedRevision\":3,\"configuration\":";

        // 같은 외부 ID를 두 번 보내도 서버가 각 요청에 고유한 ID를 발급해야한다.
        String callerId = "123e4567-e89b-42d3-a456-426614174000";

        var request = HttpRequest.newBuilder(
                        URI.create("http://127.0.0.1:" + port + "/services/7/configuration"))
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