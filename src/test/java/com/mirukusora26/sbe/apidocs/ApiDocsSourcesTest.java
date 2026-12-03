package com.mirukusora26.sbe.apidocs;

import com.sun.net.httpserver.HttpServer;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.atomic.AtomicReference;
import org.junit.jupiter.api.Test;
import org.springframework.mock.env.MockEnvironment;
import tools.jackson.databind.json.JsonMapper;

import static org.assertj.core.api.Assertions.assertThat;

class ApiDocsSourcesTest {
    @Test
    void readsTheConfiguredServiceWithItsOwnToken() throws Exception {
        var token = "fixture-document-access-token-0123";
        var receivedToken = new AtomicReference<String>();
        var receivedPath = new AtomicReference<String>();
        var server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.createContext("/", exchange -> {
            try (exchange) {
                receivedPath.set(exchange.getRequestURI().getPath());
                receivedToken.set(exchange.getRequestHeaders().getFirst("X-SBE-Docs-Token"));
                var body = "{\"openapi\":\"3.1.0\",\"paths\":{}}".getBytes(StandardCharsets.UTF_8);
                exchange.sendResponseHeaders(200, body.length);
                exchange.getResponseBody().write(body);
            }
        });
        server.start();

        var environment = new MockEnvironment()
                .withProperty("sbe.api-docs.sources.class-schedule.origin",
                        "http://127.0.0.1:" + server.getAddress().getPort())
                .withProperty("sbe.api-docs.sources.class-schedule.token", token)
                .withProperty("sbe.api-docs.sources.disabled.origin", "https://example.test");
        try {
            var sources = new ApiDocsSources(environment, JsonMapper.builder().build());
            try {
                assertThat(sources.codes()).containsExactly("class-schedule");
                assertThat(new String(sources.read("class-schedule"), StandardCharsets.UTF_8))
                        .isEqualTo("{\"openapi\":\"3.1.0\",\"paths\":{}}");
                assertThat(receivedPath.get()).isEqualTo("/api/class-schedule/v3/api-docs");
                assertThat(receivedToken.get()).isEqualTo(token);
            } finally {
                sources.close();
            }
        } finally {
            server.stop(0);
        }
    }
}
