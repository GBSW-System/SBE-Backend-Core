package com.mirukusora26.sbe.starter;

import com.sun.net.httpserver.HttpServer;
import java.net.InetSocketAddress;
import java.time.Duration;
import java.util.Map;
import java.util.UUID;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.ValueSource;
import org.springframework.boot.autoconfigure.EnableAutoConfiguration;
import org.springframework.boot.builder.SpringApplicationBuilder;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.boot.web.server.servlet.context.ServletWebServerApplicationContext;
import org.springframework.core.env.MapPropertySource;
import org.springframework.core.env.StandardEnvironment;
import org.springframework.web.client.RestClient;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.json.JsonMapper;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatThrownBy;

/** 임시 웹 서버와 모의 코어를 사용해 포트 보고, 인증 헤더 처리 및 설정 우선순위를 검증한다. */
class ServicePortReporterTests {
    /** 포트 보고를 받을 테스트 서버에서 Authorization 헤더를 확인할 때 사용하는 값이다. */
    private static final String TOKEN = "test-service-token";
    /** 예약 작업이 보낸 요청을 테스트 스레드가 도착 순서대로 검사하기 위한 큐다. */
    private final LinkedBlockingQueue<Call> requests = new LinkedBlockingQueue<>();
    /** 포트 보고를 실제 HTTP로 수신하고 테스트가 끝날 때 종료하는 로컬 서버다. */
    private HttpServer core;

    /** 보고 주기가 90초 임대 기간보다 짧아야 다음 보고로 갱신할 수 있다. */
    @Test
    void schedulesRenewalBeforeTheLeaseExpires() {
        var connect = Duration.ofSeconds(2);
        var read = Duration.ofSeconds(4);
        var interval = Duration.ofMillis(89_999);
        var settings = new SubBackendAutoConfiguration.CoreSettings("http://localhost", 7, "", null,
                connect, read, interval);
        assertThat(settings.reportInterval()).isEqualTo(interval);
        assertThatThrownBy(() -> new SubBackendAutoConfiguration.CoreSettings("http://localhost", 7, "", null,
                connect, read, Duration.ofSeconds(90))).isInstanceOf(IllegalArgumentException.class)
                .hasMessageContaining("90초");
    }

    /**
     * 환경변수 이름으로 지정한 시간이 코어 HTTP 클라이언트 설정과 포트 보고 간격에 반영되는지 확인한다.
     *
     * @throws InterruptedException 모의 서버가 포트 보고를 기다리다가 중단된 경우
     */
    @Test
    void environmentAliasesSetClientTimeoutsAndTheRenewalInterval() throws InterruptedException {
        try (var context = application(Map.of("SBE_SERVICE_TOKEN", TOKEN, "SBE_CORE_CONNECT_TIMEOUT", "1100ms",
                "SBE_CORE_READ_TIMEOUT", "2200ms", "SBE_PORT_REPORT_INTERVAL", "200ms"))) {
            var settings = context.getBean(SubBackendAutoConfiguration.CoreSettings.class);
            assertThat(settings.connectTimeout()).isEqualTo(Duration.ofMillis(1100));
            assertThat(settings.readTimeout()).isEqualTo(Duration.ofMillis(2200));
            assertThat(settings.reportInterval()).isEqualTo(Duration.ofMillis(200));
            var first = requests.poll(5, TimeUnit.SECONDS);
            assertThat(first).isNotNull();
            assertThat(requests.poll(3, TimeUnit.SECONDS)).isEqualTo(first);
        }
    }

    /**
     * 모의 코어가 수신한 요청의 검증 대상 값을 저장한다.
     *
     * @param method 요청의 HTTP 메서드
     * @param path 코어 기본 경로를 포함한 요청 경로
     * @param authorization 요청에 포함된 Authorization 헤더 값
     * @param body 포트 보고 요청의 JSON 본문
     */
    private record Call(String method, String path, String authorization, JsonNode body) {}

    /**
     * 각 테스트에서 포트 보고를 기록하고 리다이렉트를 반환할 모의 코어를 시작한다.
     *
     * @throws Exception 모의 서버를 만들 수 없는 경우
     */
    @BeforeEach
    void start() throws Exception {
        var mapper = JsonMapper.builder().build();
        core = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        core.createContext("/", exchange -> {
            try (exchange) {
                requests.add(new Call(exchange.getRequestMethod(), exchange.getRequestURI().getPath(),
                        exchange.getRequestHeaders().getFirst("Authorization"),
                        mapper.readTree(exchange.getRequestBody().readAllBytes())));
                // 리다이렉트 주소에는 서버 토큰을 보내면 안 된다.
                exchange.getResponseHeaders().set("Location", "/unexpected");
                exchange.sendResponseHeaders(307, -1);
            }
        });
        core.start();
    }

    /** 모의 코어를 중단하고 테스트에 사용한 포트를 반환한다. */
    @AfterEach
    void stop() {
        core.stop(0);
    }

    /** 스타터 자동 설정을 적용할 테스트용 하위 서비스를 구성한다. */
    @Configuration(proxyBeanMethods = false)
    @EnableAutoConfiguration
    static class TestApplication {
        /**
         * 컨텍스트 경로를 확인할 수 있도록 고정된 서비스 코드를 제공한다.
         *
         * @return 테스트용 하위 서비스
         */
        @Bean
        SubBackend service() {
            return new SubBackend("example");
        }
    }

    /**
     * 지정한 설정으로 하위 서비스를 시작하고 코어 주소를 모의 서버로 연결한다.
     *
     * @param settings 이번 테스트에서 우선 적용할 설정
     * @return 테스트가 끝날 때 닫아야 하는 웹 서버 컨텍스트
     */
    private ServletWebServerApplicationContext application(Map<String, Object> settings) {
        var app = new SpringApplicationBuilder(TestApplication.class)
                .properties("server.port=0", "spring.main.banner-mode=off", "logging.level.root=WARN")
                .initializers(context -> {
                    var properties = context.getEnvironment().getPropertySources();
                    // 개발 PC의 환경변수가 독립 실행 테스트에 서비스 계정을 주입하지 않게 한다.
                    properties.remove(StandardEnvironment.SYSTEM_ENVIRONMENT_PROPERTY_SOURCE_NAME);
                    properties.addFirst(new MapPropertySource("core", Map.of("sbe.core.allow-loopback-http", true,
                            "SBE_API_URL", "http://127.0.0.1:" + core.getAddress().getPort() + "/gateway")));
                    properties.addFirst(new MapPropertySource("test", settings));
                });
        return (ServletWebServerApplicationContext) app.run();
    }

    /**
     * 실제 서버 포트를 보고하고 리다이렉트 응답 뒤에는 인증 헤더를 다시 보내지 않는지 검증한다.
     *
     * @throws Exception 요청을 기다리는 테스트 스레드가 중단된 경우
     */
    @Test
    void reportsTheLiveServletPortAndDoesNotForwardTheCredentialOnRedirect() throws Exception {
        try (var context = application(Map.of("SBE_SERVICE_TOKEN", TOKEN))) {
            var call = requests.poll(5, TimeUnit.SECONDS);
            assertThat(call).isNotNull();
            assertThat(context.getServletContext().getContextPath()).isEqualTo("/api/example");
            assertThat(call.method()).isEqualTo("PUT");
            assertThat(call.path()).isEqualTo("/gateway/api/sbe/service-account/ports");
            assertThat(call.authorization()).isEqualTo("Bearer " + TOKEN);
            assertThat(UUID.fromString(call.body().get("instanceId").asString())).isNotNull();
            var port = call.body().get("ports").get(0);
            assertThat(port.get("name").asString()).isEqualTo("http");
            assertThat(port.get("port").asInt()).isEqualTo(context.getWebServer().getPort()).isPositive();
            assertThat(requests.poll(300, TimeUnit.MILLISECONDS)).isNull();
        }
    }

    /**
     * 기존 환경변수로 지정한 인스턴스 식별자와 공개 포트를 보고하고 코어 경로를 중복해서 붙이지 않는지 검증한다.
     *
     * @throws Exception 요청을 기다리는 테스트 스레드가 중단된 경우
     */
    @Test
    void reportsConfiguredPublishedPortAndInstance() throws Exception {
        try (var context = application(Map.of("SBE_SERVICE_TOKEN", TOKEN,
                "SBE_INSTANCE_ID", "cafeteria-1", "SBE_PUBLISHED_HTTP_PORT", "18091",
                "SBE_API_URL", "http://127.0.0.1:" + core.getAddress().getPort() + "/api/sbe/"))) {
            var call = requests.poll(5, TimeUnit.SECONDS);
            assertThat(call).isNotNull();
            assertThat(call.path()).isEqualTo("/api/sbe/service-account/ports");
            assertThat(call.body().get("instanceId").asString()).isEqualTo("cafeteria-1");
            assertThat(call.body().get("ports").get(0).get("port").asInt()).isEqualTo(18091);
        }
    }

    /** 토큰을 생략하면 서비스 API 경로만 적용되고 포트 보고와 코어 연결은 활성화되지 않는지 검증한다. */
    @Test
    void standaloneModeDoesNotStartTheReporter() {
        try (var context = application(Map.of())) {
            assertThat(context.getServletContext().getContextPath()).isEqualTo("/api/example");
            assertThat(context.getBeansOfType(ServicePortReporter.class)).isEmpty();
            assertThat(context.getBeansOfType(CoreApiClient.class)).isEmpty();
        }
    }

    /**
     * 새 설정 이름만으로 포트 보고가 활성화되고 지정한 간격으로 반복되는지 검증한다.
     *
     * @throws InterruptedException 요청을 기다리는 테스트 스레드가 중단된 경우
     */
    @Test
    void reportsWithCanonicalSettingsAtTheConfiguredInterval() throws InterruptedException {
        try (var context = application(Map.of(
                "sbe.core.base-url", "http://127.0.0.1:" + core.getAddress().getPort() + "/canonical",
                "sbe.core.service-token", TOKEN,
                "sbe.core.service-id", "12",
                "sbe.core.instance-id", "canonical-1",
                "sbe.core.published-http-port", "18400",
                "sbe.core.connect-timeout", "1500ms",
                "sbe.core.read-timeout", "2500ms",
                "sbe.core.report-interval", "100ms"))) {
            var settings = context.getBean(SubBackendAutoConfiguration.CoreSettings.class);
            assertThat(settings.serviceId()).isEqualTo(12);
            assertThat(settings.connectTimeout()).isEqualTo(Duration.ofMillis(1500));
            assertThat(settings.readTimeout()).isEqualTo(Duration.ofMillis(2500));
            var first = requests.poll(5, TimeUnit.SECONDS);
            var second = requests.poll(3, TimeUnit.SECONDS);
            assertThat(first).isNotNull().isEqualTo(second);
            assertThat(first.path()).isEqualTo("/canonical/api/sbe/service-account/ports");
            assertThat(first.body().get("instanceId").asString()).isEqualTo("canonical-1");
            assertThat(first.body().get("ports").get(0).get("port").asInt()).isEqualTo(18400);
        }
    }

    /**
     * 새 설정과 기존 환경변수 양쪽에서 토큰을 비우면 독립 실행 모드를 유지하는지 검증한다.
     *
     * @param key 빈 값을 지정할 토큰 설정 이름
     */
    @ParameterizedTest
    @ValueSource(strings = {"sbe.core.service-token", "SBE_SERVICE_TOKEN"})
    void aBlankTokenDisablesCoreReporting(String key) {
        try (var context = application(Map.of(key, ""))) {
            assertThat(context.getBeansOfType(ServicePortReporter.class)).isEmpty();
            assertThat(context.getBeansOfType(CoreApiClient.class)).isEmpty();
        }
    }

    /**
     * 밀리초보다 짧은 제한 시간이나 보고 주기를 시작 시점에 거부하는지 검증한다.
     *
     * @param key 유효하지 않은 시간을 지정할 설정 이름
     */
    @ParameterizedTest
    @ValueSource(strings = {"sbe.core.connect-timeout", "sbe.core.read-timeout", "sbe.core.report-interval"})
    void rejectsDurationsBelowOneMillisecond(String key) {
        assertThatThrownBy(() -> application(Map.of(key, "PT0.000001S")))
                .hasRootCauseInstanceOf(IllegalArgumentException.class)
                .hasRootCauseMessage("코어 연결·응답 제한 시간과 포트 보고 주기는 각각 1ms 이상이어야 합니다.");
    }

    /** 원격 HTTP 주소와 사용자 정보가 포함된 주소를 거부하고 예외 메시지에도 사용자 정보가 노출되지 않는지 검증한다. */
    @Test
    void refusesRemotePlaintextAndCredentialsInTheCoreUrl() {
        var builder = RestClient.builder();
        assertThatThrownBy(() -> new CoreApiClient(builder, "http://127.0.0.1", TOKEN, Duration.ofSeconds(1), Duration.ofSeconds(1), false))
                .isInstanceOf(IllegalArgumentException.class);
        assertThatThrownBy(() -> new CoreApiClient(builder, "http://example.com", TOKEN, Duration.ofSeconds(1), Duration.ofSeconds(1), false))
                .isInstanceOf(IllegalArgumentException.class);
        assertThatThrownBy(() -> new CoreApiClient(builder, "https://secret@example.com", TOKEN, Duration.ofSeconds(1), Duration.ofSeconds(1), false))
                .isInstanceOf(IllegalArgumentException.class).hasMessageNotContaining("secret");
    }
}
