package com.mirukusora26.sbe.apidocs;

import com.sun.net.httpserver.HttpServer;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.FutureTask;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import org.junit.jupiter.api.Test;
import org.springframework.mock.env.MockEnvironment;
import tools.jackson.databind.json.JsonMapper;

import static org.assertj.core.api.Assertions.assertThat;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static java.util.concurrent.TimeUnit.SECONDS;

class ApiDocsSourcesTest {
    @Test
    void sharesAnInProgressDownloadButChecksAgainAfterItFinishes() throws Exception {
        var calls = new AtomicInteger();
        var received = new CountDownLatch(1);
        var release = new CountDownLatch(1);
        var server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.createContext("/", exchange -> {
            try (exchange) {
                int call = calls.incrementAndGet();
                received.countDown();
                try {
                    if (!release.await(4, SECONDS)) return;
                } catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                    return;
                }
                var body = (call == 2 ? "{}" : "{\"openapi\":\"3.1.0\",\"paths\":{}}")
                        .getBytes(StandardCharsets.UTF_8);
                exchange.sendResponseHeaders(200, body.length);
                exchange.getResponseBody().write(body);
            }
        });
        server.start();
        var environment = new MockEnvironment()
                .withProperty("sbe.api-docs.sources.calendar.origin",
                        "http://127.0.0.1:" + server.getAddress().getPort())
                .withProperty("sbe.api-docs.sources.calendar.token", "fixture-document-access-token-0123");
        var sources = new ApiDocsSources(environment, JsonMapper.builder().build());
        try {
            var first = new FutureTask<>(() -> sources.read("calendar"));
            Thread.ofVirtual().start(first);
            assertThat(received.await(2, SECONDS)).isTrue();
            var second = new FutureTask<>(() -> sources.read("calendar"));
            var reader = Thread.ofVirtual().start(second);
            long deadline = System.nanoTime() + Duration.ofSeconds(2).toNanos();
            while (reader.getState() != Thread.State.WAITING && System.nanoTime() < deadline) {
                Thread.sleep(1);
            }
            assertThat(reader.getState()).isEqualTo(Thread.State.WAITING);
            release.countDown();

            assertThat(first.get(2, SECONDS)).isEqualTo(second.get(2, SECONDS));
            assertThat(calls).hasValue(1);
            var invalid = assertThrows(ApiDocsSources.Failure.class, () -> sources.read("calendar"));
            assertThat(invalid.reason).isEqualTo(ApiDocsSources.Reason.INVALID_DOCUMENT);
            assertThat(sources.read("calendar")).isNotEmpty();
            assertThat(calls).hasValue(3);
        } finally {
            release.countDown();
            sources.close();
            server.stop(0);
        }
    }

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
